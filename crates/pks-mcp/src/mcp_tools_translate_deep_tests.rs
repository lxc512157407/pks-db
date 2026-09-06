//! MCP tools_translate 深度正确性测试 — 发现真正的bug
//!
//! 铁律 16/17：精确断言验证翻译结果

use crate::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value, translate_filters,
};
use crate::protocol::AggregateFunction;
use serde_json::json;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════════════
//  translate_filter_value 深度测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn translate_math_operators_basic() {
    assert_eq!(
        translate_filter_value(&json!({">": 5}), 0),
        json!({"$gt": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({">=": 5}), 0),
        json!({"$gte": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"<": 5}), 0),
        json!({"$lt": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"<=": 5}), 0),
        json!({"$lte": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"=": 5}), 0),
        json!({"$eq": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"!=": 5}), 0),
        json!({"$ne": 5})
    );
}

#[test]
fn translate_non_math_operator_passthrough() {
    assert_eq!(
        translate_filter_value(&json!({"$gt": 5}), 0),
        json!({"$gt": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"$eq": 5}), 0),
        json!({"$eq": 5})
    );
    assert_eq!(
        translate_filter_value(&json!({"unknown": 5}), 0),
        json!({"unknown": 5})
    );
}

#[test]
fn translate_non_object_passthrough() {
    assert_eq!(translate_filter_value(&json!(5), 0), json!(5));
    assert_eq!(translate_filter_value(&json!("hello"), 0), json!("hello"));
    assert_eq!(translate_filter_value(&json!(null), 0), json!(null));
    assert_eq!(translate_filter_value(&json!(true), 0), json!(true));
    assert_eq!(
        translate_filter_value(&json!([1, 2, 3]), 0),
        json!([1, 2, 3])
    );
}

#[test]
fn translate_mixed_math_and_non_math_keys_bug() {
    // BUG: 如果一个对象同时包含数学运算符和非数学运算符键
    // 代码检查 has_math=true，然后翻译所有键，但非数学键保持原样
    let input = json!({">": 5, "name": "Alice"});
    let result = translate_filter_value(&input, 0);

    // 实际行为：数学运算符被翻译，非数学键保持原样
    assert_eq!(result, json!({"$gt": 5, "name": "Alice"}));
    // 注意：这可能不是期望的行为！一个filter不应该同时有 > 和 name
}

#[test]
fn translate_nested_and_keys_translated() {
    // BUG 已修复：$and/$or/$nor 嵌套元素中的数学运算符键现在被翻译
    let input = json!({
        "$and": [
            {">": 5},
            {"<": 10}
        ]
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$and": [
                {"$gt": 5},
                {"$lt": 10}
            ]
        }),
        "嵌套元素的数学运算符键应被翻译"
    );
}

#[test]
fn translate_nested_or_keys_translated() {
    // BUG 已修复
    let input = json!({
        "$or": [
            {"=": 5},
            {"=": 10}
        ]
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$or": [
                {"$eq": 5},
                {"$eq": 10}
            ]
        }),
        "嵌套元素的数学运算符键应被翻译"
    );
}

#[test]
fn translate_nested_not_bug() {
    let input = json!({
        "$not": {">": 5}
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$not": {"$gt": 5}
        })
    );
}

#[test]
fn translate_nor_keys_translated() {
    // BUG 已修复
    let input = json!({
        "$nor": [
            {"=": 5},
            {"=": 10}
        ]
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$nor": [
                {"$eq": 5},
                {"$eq": 10}
            ]
        }),
        "嵌套元素的数学运算符键应被翻译"
    );
}

#[test]
fn translate_and_with_multiple_keys_bug() {
    // BUG: $and 对象有多个键时不会被识别为逻辑运算符
    // 因为代码检查 map.len() == 1
    let input = json!({
        "$and": [{"=": 5}],
        "extra": "value"
    });
    let result = translate_filter_value(&input, 0);

    // $and 多键已被修复识别，内部 "=" 正确翻译为 "$eq"（v1.6 语法规范化）
    let expected = json!({
        "$and": [{"$eq": 5}],
        "extra": "value"
    });
    assert_eq!(result, expected);
}

#[test]
fn translate_not_with_multiple_keys_bug() {
    // FIXED: $not 即使有多个键也应递归翻译其内容
    let input = json!({
        "$not": {">": 5},
        "extra": "value"
    });
    let result = translate_filter_value(&input, 0);

    assert_eq!(
        result,
        json!({
            "$not": {"$gt": 5},
            "extra": "value"
        })
    );
}

#[test]
fn translate_filters_batch() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">": 18}));
    filters.insert("name".to_string(), json!("Alice"));

    let result = translate_filters(&filters);

    assert_eq!(result["age"], json!({"$gt": 18}));
    assert_eq!(result["name"], json!("Alice"));
}

// ═══════════════════════════════════════════════════════════════════════
//  parse_select 深度测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn parse_select_basic() {
    let select = vec![json!("name"), json!("age")];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["users"], vec!["name", "age"]);
}

#[test]
fn parse_select_dot_notation() {
    let select = vec![json!("name"), json!("orders.amount")];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["users"], vec!["name"]);
    assert_eq!(result["orders"], vec!["amount"]);
}

#[test]
fn parse_select_multiple_dot_fields() {
    let select = vec![json!("orders.amount"), json!("orders.date")];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["orders"], vec!["amount", "date"]);
    assert!(!result.contains_key("users"));
}

#[test]
fn parse_select_empty_table_part_bug() {
    // BUG: 当表名部分为空时（如 ".field"），字段被静默忽略
    let select = vec![json!(".amount")];
    let result = parse_select(&select, "users", None);

    // 实际行为：空表名被忽略
    assert!(result.is_empty(), "BUG: 空表名的字段被静默忽略");
}

#[test]
fn parse_select_empty_field_part_bug() {
    // BUG: 当字段名部分为空时（如 "table."），字段被静默忽略
    let select = vec![json!("orders.")];
    let result = parse_select(&select, "users", None);

    // 实际行为：空字段名被忽略
    assert!(result.is_empty(), "BUG: 空字段名被静默忽略");
}

#[test]
fn parse_select_non_string_items_ignored() {
    let select = vec![json!("name"), json!(42), json!(null), json!(true)];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["users"], vec!["name"]);
}

#[test]
fn parse_select_empty_string_ignored() {
    let select = vec![json!("name"), json!(""), json!("age")];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["users"], vec!["name", "age"]);
}

#[test]
fn parse_select_empty_array() {
    let select: Vec<serde_json::Value> = vec![];
    let result = parse_select(&select, "users", None);

    assert!(result.is_empty());
}

#[test]
fn parse_select_dot_at_start() {
    // ".field" - 表名为空
    let select = vec![json!(".field")];
    let result = parse_select(&select, "users", None);

    assert!(result.is_empty(), "表名为空时字段应被忽略");
}

#[test]
fn parse_select_dot_at_end() {
    // "table." - 字段名为空
    let select = vec![json!("table.")];
    let result = parse_select(&select, "users", None);

    assert!(result.is_empty(), "字段名为空时应被忽略");
}

#[test]
fn parse_select_multiple_dots() {
    // "a.b.c" - 只在第一个点处分割
    let select = vec![json!("a.b.c")];
    let result = parse_select(&select, "users", None);

    assert_eq!(result["a"], vec!["b.c"]);
}

// ═══════════════════════════════════════════════════════════════════════
//  parse_agg_func 深度测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn parse_agg_func_basic() {
    assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("max").unwrap(), AggregateFunction::Max);
    assert_eq!(parse_agg_func("min").unwrap(), AggregateFunction::Min);
}

#[test]
fn parse_agg_func_case_insensitive() {
    assert_eq!(parse_agg_func("COUNT").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("Sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("AVG").unwrap(), AggregateFunction::Avg);
}

#[test]
fn parse_agg_func_aliases() {
    assert_eq!(parse_agg_func("average").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("mean").unwrap(), AggregateFunction::Avg);
    assert_eq!(
        parse_agg_func("count_distinct").unwrap(),
        AggregateFunction::CountDistinct
    );
}

#[test]
fn parse_agg_func_unknown_rejects_bug() {
    // FIX: 未知的聚合函数应该返回错误，而不是默认 Count
    assert!(parse_agg_func("unknown").is_err());
    assert!(parse_agg_func("").is_err());
    assert!(parse_agg_func("median").is_err());
    assert!(parse_agg_func("SUMX").is_err());
}

// ═══════════════════════════════════════════════════════════════════════
//  parse_legacy_operation 深度测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn parse_legacy_basic_operations() {
    assert!(parse_legacy_operation("select").is_ok());
    assert!(parse_legacy_operation("insert").is_ok());
    assert!(parse_legacy_operation("update").is_ok());
    assert!(parse_legacy_operation("delete").is_ok());
}

#[test]
fn parse_legacy_case_insensitive() {
    assert!(parse_legacy_operation("SELECT").is_ok());
    assert!(parse_legacy_operation("Insert").is_ok());
    assert!(parse_legacy_operation("UPDATE").is_ok());
}

#[test]
fn parse_legacy_underscore_variants() {
    assert!(parse_legacy_operation("vector_search").is_ok());
    assert!(parse_legacy_operation("vectorsearch").is_ok());
    assert!(parse_legacy_operation("text_search").is_ok());
    assert!(parse_legacy_operation("textsearch").is_ok());
}

#[test]
fn parse_legacy_unknown_returns_error() {
    assert!(parse_legacy_operation("unknown").is_err());
    assert!(parse_legacy_operation("").is_err());
    assert!(parse_legacy_operation("select2").is_err());
}

#[test]
fn parse_legacy_all_operations() {
    let ops = vec![
        "select",
        "insert",
        "upsert",
        "update",
        "delete",
        "aggregate",
        "vector_search",
        "vectorsearch",
        "text_search",
        "textsearch",
        "hybrid_search",
        "hybridsearch",
        "observe",
        "actuate",
        "subscribe",
        "remember",
        "recall",
        "forget",
        "saga",
        "pipeline",
        "call",
        "begin",
        "commit",
        "rollback",
        "dedup_check",
        "dedup_find",
        "graph_add_edge",
        "graph_query_edge",
        "graph_query_degree",
        "graph_top_nodes",
        "alt_index_build",
        "alt_index_lookup",
        "alt_index_stats",
        "camal_tune",
        "camal_status",
        "kg_add_triple",
        "kg_query",
        "kg_path_query",
        "kg_transitive_closure",
        "kg_forward_reason",
    ];

    for op in ops {
        assert!(parse_legacy_operation(op).is_ok(), "操作 '{}' 应被识别", op);
    }
}
