//! mcp/server/tools_translate.rs 覆盖率测试 — 过滤器翻译与 Select 解析
//!
//! 对标 src/dsqp/server/tools_translate.rs：
//! - translate_filters / translate_filter_value：数学运算符 → $运算符，$and/$or/$nor/$not 递归
//! - parse_select：点号跨表语法 → fields HashMap
//! - parse_agg_func：聚合函数名 → AggregateFunction 枚举
//! - parse_legacy_operation：60 个内部操作名 → DsqpOperation 枚举
//!
//! 对标铁律 16（测试分离，pub(crate) 经 #[doc(hidden)] pub 暴露）+ 铁律 17（AAA + 精确断言）。

use pks_db::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filter_value, translate_filters,
};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use serde_json::json;
use std::collections::HashMap;

// ════════════════════════════════════════════════════════════════════
// translate_filters / translate_filter_value
// ════════════════════════════════════════════════════════════════════

/// 测试 translate_filters：混合数学运算符 + 已转换 $ 格式 + 纯值。
#[test]
fn translate_filters_mixed_formats() {
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({">=": 18, "<": 65}));
    filters.insert("name".to_string(), json!({"$ne": "admin"}));
    filters.insert("status".to_string(), json!("active"));

    let result = translate_filters(&filters);
    assert_eq!(result["age"], json!({"$gte": 18, "$lt": 65}));
    assert_eq!(result["name"], json!({"$ne": "admin"}));
    assert_eq!(result["status"], json!("active"));
}

/// 测试 translate_filter_value：$and 逻辑运算符递归翻译。
#[test]
fn translate_filter_value_and_recursive() {
    let v = json!({"$and": [{"age": {">": 18}}, {"score": {"<=": 100}}]});
    let result = translate_filter_value(&v, 0);
    let map = result.as_object().expect("应为 Object");
    assert!(map.contains_key("$and"));
    let arr = map["$and"].as_array().expect("应为 Array");
    assert_eq!(arr.len(), 2);
    // 嵌套的 > 应被翻译为 $gt
    assert_eq!(arr[0]["age"]["$gt"], json!(18));
    assert_eq!(arr[1]["score"]["$lte"], json!(100));
}

/// 测试 translate_filter_value：$or 逻辑运算符递归。
#[test]
fn translate_filter_value_or_recursive() {
    let v = json!({"$or": [{"x": {"=": 1}}, {"y": {"!=": 2}}]});
    let result = translate_filter_value(&v, 0);
    let arr = result["$or"].as_array().expect("应为 Array");
    assert_eq!(arr[0]["x"]["$eq"], json!(1));
    assert_eq!(arr[1]["y"]["$ne"], json!(2));
}

/// 测试 translate_filter_value：$nor 逻辑运算符递归。
#[test]
fn translate_filter_value_nor_recursive() {
    let v = json!({"$nor": [{"a": {">=": 5}}]});
    let result = translate_filter_value(&v, 0);
    assert_eq!(result["$nor"][0]["a"]["$gte"], json!(5));
}

/// 测试 translate_filter_value：$and 中非 Object 元素原样保留。
#[test]
fn translate_filter_value_and_non_object_item_preserved() {
    let v = json!({"$and": [42, "str", true]});
    let result = translate_filter_value(&v, 0);
    let arr = result["$and"].as_array().expect("应为 Array");
    assert_eq!(arr[0], json!(42));
    assert_eq!(arr[1], json!("str"));
    assert_eq!(arr[2], json!(true));
}

/// 测试 translate_filter_value：$not 递归翻译。
#[test]
fn translate_filter_value_not_recursive() {
    let v = json!({"$not": {">": 10}});
    let result = translate_filter_value(&v, 0);
    assert_eq!(result["$not"]["$gt"], json!(10));
}

/// 测试 translate_filter_value：全部 6 个数学运算符转换。
#[test]
fn translate_filter_value_all_math_operators() {
    let v = json!({">": 1, ">=": 2, "<": 3, "<=": 4, "=": 5, "!=": 6});
    let result = translate_filter_value(&v, 0);
    let map = result.as_object().expect("应为 Object");
    assert_eq!(map["$gt"], json!(1));
    assert_eq!(map["$gte"], json!(2));
    assert_eq!(map["$lt"], json!(3));
    assert_eq!(map["$lte"], json!(4));
    assert_eq!(map["$eq"], json!(5));
    assert_eq!(map["$ne"], json!(6));
}

/// 测试 translate_filter_value：数学运算符与非运算符混合（仅翻译数学部分）。
#[test]
fn translate_filter_value_math_and_non_math_mixed() {
    let v = json!({">": 1, "$exists": true, "other": "val"});
    let result = translate_filter_value(&v, 0);
    let map = result.as_object().expect("应为 Object");
    assert_eq!(map["$gt"], json!(1));
    assert!(map.contains_key("$exists"));
    assert_eq!(map["other"], json!("val"));
}

/// 测试 translate_filter_value：无数学运算符的 Object 原样保留。
#[test]
fn translate_filter_value_no_math_preserved() {
    let v = json!({"$in": [1, 2, 3], "$exists": true});
    let result = translate_filter_value(&v, 0);
    assert_eq!(result, v);
}

/// 测试 translate_filter_value：非 Object 值（数字/字符串/数组/null）原样返回。
#[test]
fn translate_filter_value_non_object_passthrough() {
    assert_eq!(translate_filter_value(&json!(42), 0), json!(42));
    assert_eq!(translate_filter_value(&json!("str"), 0), json!("str"));
    assert_eq!(
        translate_filter_value(&json!([1, 2, 3]), 0),
        json!([1, 2, 3])
    );
    assert_eq!(translate_filter_value(&json!(null), 0), json!(null));
    assert_eq!(translate_filter_value(&json!(true), 0), json!(true));
}

/// 测试 translate_filter_value：逻辑运算符但非数组值（不进入逻辑分支，当普通 Object 处理）。
#[test]
fn translate_filter_value_logical_non_array_falls_through() {
    // $and 存在但值不是数组 → 不进入逻辑分支，has_math=false → 原样返回
    let v = json!({"$and": "not_array"});
    let result = translate_filter_value(&v, 0);
    assert_eq!(result, v);
}

/// 测试 translate_filter_value：逻辑运算符但 map.len()!=1（多 key，不进入逻辑分支）。
#[test]
fn translate_filter_value_logical_multi_keys_falls_through() {
    let v = json!({"$and": [1], "$or": [2]});
    let result = translate_filter_value(&v, 0);
    assert_eq!(result, v);
}

// ════════════════════════════════════════════════════════════════════
// parse_select
// ════════════════════════════════════════════════════════════════════

/// 测试 parse_select：点号跨表语法 + 普通字段混合。
#[test]
fn parse_select_dot_and_plain_mixed() {
    let select = vec![
        json!("name"),
        json!("orders.amount"),
        json!("orders.date"),
        json!("age"),
    ];
    let fields = parse_select(&select, "users", None);
    assert_eq!(fields["users"], vec!["name", "age"]);
    assert_eq!(fields["orders"], vec!["amount", "date"]);
}

/// 测试 parse_select：空数组返回空 HashMap。
#[test]
fn parse_select_empty_returns_empty() {
    let fields = parse_select(&[], "users", None);
    assert!(fields.is_empty());
}

/// 测试 parse_select：非字符串元素被跳过。
#[test]
fn parse_select_non_string_items_skipped() {
    let select = vec![json!("name"), json!(42), json!(true), json!(null)];
    let fields = parse_select(&select, "users", None);
    assert_eq!(fields["users"], vec!["name"]);
}

/// 测试 parse_select：空字符串被跳过。
#[test]
fn parse_select_empty_string_skipped() {
    let select = vec![json!(""), json!("name")];
    let fields = parse_select(&select, "users", None);
    assert_eq!(fields["users"], vec!["name"]);
}

/// 测试 parse_select：点号但表名为空（".field"）被跳过。
#[test]
fn parse_select_empty_table_part_skipped() {
    let select = vec![json!(".field"), json!("name")];
    let fields = parse_select(&select, "users", None);
    assert_eq!(fields["users"], vec!["name"]);
    assert!(!fields.contains_key(""));
}

/// 测试 parse_select：点号但字段名为空（"table."）被跳过。
#[test]
fn parse_select_empty_field_part_skipped() {
    let select = vec![json!("orders."), json!("name")];
    let fields = parse_select(&select, "users", None);
    assert_eq!(fields["users"], vec!["name"]);
    assert!(!fields.contains_key("orders"));
}

/// 测试 parse_select：多表点号语法分组正确。
#[test]
fn parse_select_multiple_tables_grouped() {
    let select = vec![json!("a.x"), json!("b.y"), json!("a.z"), json!("b.w")];
    let fields = parse_select(&select, "main", None);
    assert_eq!(fields["a"], vec!["x", "z"]);
    assert_eq!(fields["b"], vec!["y", "w"]);
    assert!(!fields.contains_key("main"));
}

// ════════════════════════════════════════════════════════════════════
// parse_agg_func
// ════════════════════════════════════════════════════════════════════

/// 测试 parse_agg_func：全部已知变体。
#[test]
fn parse_agg_func_all_known_variants() {
    assert_eq!(parse_agg_func("count").unwrap(), AggregateFunction::Count);
    assert_eq!(
        parse_agg_func("count_distinct").unwrap(),
        AggregateFunction::CountDistinct
    );
    assert_eq!(parse_agg_func("sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("avg").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("average").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("mean").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("max").unwrap(), AggregateFunction::Max);
    assert_eq!(parse_agg_func("min").unwrap(), AggregateFunction::Min);
}

/// 测试 parse_agg_func：大小写不敏感。
#[test]
fn parse_agg_func_case_insensitive() {
    assert_eq!(parse_agg_func("COUNT").unwrap(), AggregateFunction::Count);
    assert_eq!(parse_agg_func("Sum").unwrap(), AggregateFunction::Sum);
    assert_eq!(parse_agg_func("AVG").unwrap(), AggregateFunction::Avg);
    assert_eq!(parse_agg_func("MAX").unwrap(), AggregateFunction::Max);
}

/// 测试 parse_agg_func：未知函数名应返回错误。
#[test]
fn parse_agg_func_unknown_falls_back_to_count() {
    assert!(parse_agg_func("median").is_err());
    assert!(parse_agg_func("").is_err());
    assert!(parse_agg_func("unknown_func").is_err());
}

// ════════════════════════════════════════════════════════════════════
// parse_legacy_operation
// ════════════════════════════════════════════════════════════════════

/// 测试 parse_legacy_operation：基础 CRUD 操作。
#[test]
fn parse_legacy_operation_crud() {
    assert_eq!(
        parse_legacy_operation("select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        parse_legacy_operation("upsert").unwrap(),
        DsqpOperation::Upsert
    );
    assert_eq!(
        parse_legacy_operation("update").unwrap(),
        DsqpOperation::Update
    );
    assert_eq!(
        parse_legacy_operation("delete").unwrap(),
        DsqpOperation::Delete
    );
    assert_eq!(
        parse_legacy_operation("aggregate").unwrap(),
        DsqpOperation::Aggregate
    );
}

/// 测试 parse_legacy_operation：大小写不敏感。
#[test]
fn parse_legacy_operation_case_insensitive() {
    assert_eq!(
        parse_legacy_operation("SELECT").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        parse_legacy_operation("Insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        parse_legacy_operation("DELETE").unwrap(),
        DsqpOperation::Delete
    );
}

/// 测试 parse_legacy_operation：搜索类操作（含下划线和无下划线两种形式）。
#[test]
fn parse_legacy_operation_search_ops() {
    assert_eq!(
        parse_legacy_operation("vector_search").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        parse_legacy_operation("vectorsearch").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        parse_legacy_operation("text_search").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        parse_legacy_operation("textsearch").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        parse_legacy_operation("hybrid_search").unwrap(),
        DsqpOperation::HybridSearch
    );
    assert_eq!(
        parse_legacy_operation("hybridsearch").unwrap(),
        DsqpOperation::HybridSearch
    );
}

/// 测试 parse_legacy_operation：记忆/事务/管道操作。
#[test]
fn parse_legacy_operation_memory_txn_pipeline() {
    assert_eq!(
        parse_legacy_operation("observe").unwrap(),
        DsqpOperation::Observe
    );
    assert_eq!(
        parse_legacy_operation("actuate").unwrap(),
        DsqpOperation::Actuate
    );
    assert_eq!(
        parse_legacy_operation("subscribe").unwrap(),
        DsqpOperation::Subscribe
    );
    assert_eq!(
        parse_legacy_operation("remember").unwrap(),
        DsqpOperation::Remember
    );
    assert_eq!(
        parse_legacy_operation("recall").unwrap(),
        DsqpOperation::Recall
    );
    assert_eq!(
        parse_legacy_operation("forget").unwrap(),
        DsqpOperation::Forget
    );
    assert_eq!(parse_legacy_operation("saga").unwrap(), DsqpOperation::Saga);
    assert_eq!(
        parse_legacy_operation("pipeline").unwrap(),
        DsqpOperation::Pipeline
    );
    assert_eq!(parse_legacy_operation("call").unwrap(), DsqpOperation::Call);
}

/// 测试 parse_legacy_operation：事务控制。
#[test]
fn parse_legacy_operation_transaction_control() {
    assert_eq!(
        parse_legacy_operation("begin").unwrap(),
        DsqpOperation::Begin
    );
    assert_eq!(
        parse_legacy_operation("commit").unwrap(),
        DsqpOperation::Commit
    );
    assert_eq!(
        parse_legacy_operation("rollback").unwrap(),
        DsqpOperation::Rollback
    );
}

/// 测试 parse_legacy_operation：去重操作。
#[test]
fn parse_legacy_operation_dedup() {
    assert_eq!(
        parse_legacy_operation("dedup_check").unwrap(),
        DsqpOperation::DedupCheck
    );
    assert_eq!(
        parse_legacy_operation("dedup_find").unwrap(),
        DsqpOperation::DedupFind
    );
}

/// 测试 parse_legacy_operation：图操作。
#[test]
fn parse_legacy_operation_graph() {
    assert_eq!(
        parse_legacy_operation("graph_add_edge").unwrap(),
        DsqpOperation::GraphAddEdge
    );
    assert_eq!(
        parse_legacy_operation("graph_query_edge").unwrap(),
        DsqpOperation::GraphQueryEdge
    );
    assert_eq!(
        parse_legacy_operation("graph_query_degree").unwrap(),
        DsqpOperation::GraphQueryDegree
    );
    assert_eq!(
        parse_legacy_operation("graph_top_nodes").unwrap(),
        DsqpOperation::GraphTopNodes
    );
}

/// 测试 parse_legacy_operation：ALT-Index + CAMAL。
#[test]
fn parse_legacy_operation_alt_camal() {
    assert_eq!(
        parse_legacy_operation("alt_index_build").unwrap(),
        DsqpOperation::AltIndexBuild
    );
    assert_eq!(
        parse_legacy_operation("alt_index_lookup").unwrap(),
        DsqpOperation::AltIndexLookup
    );
    assert_eq!(
        parse_legacy_operation("alt_index_stats").unwrap(),
        DsqpOperation::AltIndexStats
    );
    assert_eq!(
        parse_legacy_operation("camal_tune").unwrap(),
        DsqpOperation::CamalTune
    );
    assert_eq!(
        parse_legacy_operation("camal_status").unwrap(),
        DsqpOperation::CamalStatus
    );
}

/// 测试 parse_legacy_operation：知识图谱推理。
#[test]
fn parse_legacy_operation_kg() {
    assert_eq!(
        parse_legacy_operation("kg_add_triple").unwrap(),
        DsqpOperation::KgAddTriple
    );
    assert_eq!(
        parse_legacy_operation("kg_query").unwrap(),
        DsqpOperation::KgQuery
    );
    assert_eq!(
        parse_legacy_operation("kg_path_query").unwrap(),
        DsqpOperation::KgPathQuery
    );
    assert_eq!(
        parse_legacy_operation("kg_transitive_closure").unwrap(),
        DsqpOperation::KgTransitiveClosure
    );
    assert_eq!(
        parse_legacy_operation("kg_forward_reason").unwrap(),
        DsqpOperation::KgForwardReason
    );
    assert_eq!(
        parse_legacy_operation("kg_stats").unwrap(),
        DsqpOperation::KgStats
    );
}

/// 测试 parse_legacy_operation：列式存储。
#[test]
fn parse_legacy_operation_columnar() {
    assert_eq!(
        parse_legacy_operation("columnar_create").unwrap(),
        DsqpOperation::ColumnarCreate
    );
    assert_eq!(
        parse_legacy_operation("columnar_insert").unwrap(),
        DsqpOperation::ColumnarInsert
    );
    assert_eq!(
        parse_legacy_operation("columnar_scan").unwrap(),
        DsqpOperation::ColumnarScan
    );
    assert_eq!(
        parse_legacy_operation("columnar_aggregate").unwrap(),
        DsqpOperation::ColumnarAggregate
    );
    assert_eq!(
        parse_legacy_operation("columnar_filter").unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

/// 测试 parse_legacy_operation：自动嵌入 + GraphRAG。
#[test]
fn parse_legacy_operation_embed_graphrag() {
    assert_eq!(
        parse_legacy_operation("auto_embed_config").unwrap(),
        DsqpOperation::AutoEmbedConfig
    );
    assert_eq!(
        parse_legacy_operation("auto_embed_status").unwrap(),
        DsqpOperation::AutoEmbedStatus
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_insert").unwrap(),
        DsqpOperation::GraphRagInsert
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_search").unwrap(),
        DsqpOperation::GraphRagSearch
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_communities").unwrap(),
        DsqpOperation::GraphRagCommunities
    );
    assert_eq!(
        parse_legacy_operation("graph_rag_batch_search").unwrap(),
        DsqpOperation::GraphRagBatchSearch
    );
    assert_eq!(
        parse_legacy_operation("diskann_search").unwrap(),
        DsqpOperation::DiskAnnSearch
    );
}

/// 测试 parse_legacy_operation：备份/恢复/视图/向量操作。
#[test]
fn parse_legacy_operation_backup_vector_view() {
    assert_eq!(
        parse_legacy_operation("backup").unwrap(),
        DsqpOperation::Backup
    );
    assert_eq!(
        parse_legacy_operation("restore").unwrap(),
        DsqpOperation::Restore
    );
    assert_eq!(
        parse_legacy_operation("vector_compact").unwrap(),
        DsqpOperation::VectorCompact
    );
    assert_eq!(
        parse_legacy_operation("vector_range_search").unwrap(),
        DsqpOperation::VectorRangeSearch
    );
    assert_eq!(
        parse_legacy_operation("dedup_vector").unwrap(),
        DsqpOperation::DedupVector
    );
    assert_eq!(
        parse_legacy_operation("batch_vector_search").unwrap(),
        DsqpOperation::BatchVectorSearch
    );
    assert_eq!(
        parse_legacy_operation("vector_merge").unwrap(),
        DsqpOperation::VectorMerge
    );
    assert_eq!(
        parse_legacy_operation("create_view").unwrap(),
        DsqpOperation::CreateView
    );
    assert_eq!(
        parse_legacy_operation("drop_view").unwrap(),
        DsqpOperation::DropView
    );
    assert_eq!(
        parse_legacy_operation("query_view").unwrap(),
        DsqpOperation::QueryView
    );
}

/// 测试 parse_legacy_operation：未知操作返回错误。
#[test]
fn parse_legacy_operation_unknown_returns_error() {
    let result = parse_legacy_operation("unknown_op");
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("unknown operation"));
}

/// 测试 parse_legacy_operation：空字符串返回错误。
#[test]
fn parse_legacy_operation_empty_returns_error() {
    let result = parse_legacy_operation("");
    assert!(result.is_err());
}
