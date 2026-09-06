//! tools_route.rs 专项覆盖测试
//!
//! 覆盖目标：route_operation 主入口 + 8 个子路由函数的全部分支。
//! 所有子路由（route_graph / route_actuate 为 pub(crate)）通过 route_operation 间接测试。

use crate::mcp::server::tools_route::route_operation;
use crate::protocol::DsqpOperation;
use serde_json::{Value, json};

// ─── route_operation 顶层入口 ───

#[test]
fn route_operation_unknown_returns_error() {
    let result = route_operation("nonexistent", &json!({}));
    assert!(result.is_err(), "未知操作应返回错误");
    assert!(
        result.is_err() && result.unwrap_err().contains("unknown operation"),
        "错误信息应包含 unknown operation"
    );
}

// ─── route_insert 分支 ───

#[test]
fn route_insert_kg_triple_explicit_flag() {
    // 显式 kg=true + subject → KgAddTriple
    let args = json!({"kg": true, "subject": "s1", "predicate": "p", "object": "o"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::KgAddTriple
    );
}

#[test]
fn route_insert_kg_triple_by_type() {
    // _type=triple + subject → KgAddTriple（隐式知识图谱）
    let args = json!({"_type": "triple", "subject": "s1"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::KgAddTriple
    );
}

#[test]
fn route_insert_graph_edge() {
    // src + dst → GraphAddEdge
    let args = json!({"src": "node1", "dst": "node2"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::GraphAddEdge
    );
}

#[test]
fn route_insert_upsert() {
    let args = json!({"upsert": true, "key": "k1"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::Upsert
    );
}

#[test]
fn route_insert_columnar() {
    let args = json!({"columnar": true, "data": [1, 2, 3]});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::ColumnarInsert
    );
}

#[test]
fn route_insert_default() {
    // 无特殊标记 → Insert
    let args = json!({"key": "k", "value": "v"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::Insert
    );
}

#[test]
fn route_insert_kg_flag_without_subject_falls_through() {
    // kg=true 但无 subject → 不走 KgAddTriple，落到 GraphAddEdge 检查
    let args = json!({"kg": true, "src": "a", "dst": "b"});
    assert_eq!(
        route_operation("insert", &args).unwrap(),
        DsqpOperation::GraphAddEdge
    );
}

// ─── route_query 分支 ───

#[test]
fn route_query_hybrid_search() {
    let args = json!({"vector": [0.1, 0.2], "query_text": "hello"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::HybridSearch
    );
}

#[test]
fn route_query_vector_search() {
    let args = json!({"vector": [0.1]});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::VectorSearch
    );
}

#[test]
fn route_query_text_search() {
    let args = json!({"query_text": "keyword"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::TextSearch
    );
}

#[test]
fn route_query_aggregate() {
    let args = json!({"aggregate": "count"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::Aggregate
    );
}

#[test]
fn route_query_dedup_find() {
    let args = json!({"dedup_threshold": 0.8});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::DedupFind
    );
}

#[test]
fn route_query_columnar_filter() {
    let args = json!({"columnar": true, "filter_op": "gt"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

#[test]
fn route_query_columnar_aggregate() {
    let args = json!({"columnar": true, "agg_type": "sum"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

#[test]
fn route_query_columnar_scan() {
    let args = json!({"columnar": true});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::ColumnarScan
    );
}

#[test]
fn route_query_select_default() {
    let args = json!({"table": "users"});
    assert_eq!(
        route_operation("query", &args).unwrap(),
        DsqpOperation::Select
    );
}

// ─── route_update（直接返回 Update）───

#[test]
fn route_update_always_returns_update() {
    let args = json!({"key": "k", "value": "v"});
    assert_eq!(
        route_operation("update", &args).unwrap(),
        DsqpOperation::Update
    );
}

// ─── route_delete 分支 ───

#[test]
fn route_delete_forget() {
    let args = json!({"action": "forget"});
    assert_eq!(
        route_operation("delete", &args).unwrap(),
        DsqpOperation::Forget
    );
}

#[test]
fn route_delete_drop_view_by_action() {
    let args = json!({"action": "drop_view"});
    assert_eq!(
        route_operation("delete", &args).unwrap(),
        DsqpOperation::DropView
    );
}

#[test]
fn route_delete_drop_view_by_field() {
    let args = json!({"view": "my_view"});
    assert_eq!(
        route_operation("delete", &args).unwrap(),
        DsqpOperation::DropView
    );
}

#[test]
fn route_delete_default() {
    let args = json!({"key": "k"});
    assert_eq!(
        route_operation("delete", &args).unwrap(),
        DsqpOperation::Delete
    );
}

// ─── route_transact 分支 ───

#[test]
fn route_transact_saga_default() {
    let args = json!({});
    assert_eq!(
        route_operation("transact", &args).unwrap(),
        DsqpOperation::Saga
    );
}

#[test]
fn route_transact_pipeline() {
    let args = json!({"mode": "pipeline"});
    assert_eq!(
        route_operation("transact", &args).unwrap(),
        DsqpOperation::Pipeline
    );
}

#[test]
fn route_transact_begin() {
    let args = json!({"mode": "begin"});
    assert_eq!(
        route_operation("transact", &args).unwrap(),
        DsqpOperation::Begin
    );
}

#[test]
fn route_transact_commit() {
    let args = json!({"mode": "commit"});
    assert_eq!(
        route_operation("transact", &args).unwrap(),
        DsqpOperation::Commit
    );
}

#[test]
fn route_transact_rollback() {
    let args = json!({"mode": "rollback"});
    assert_eq!(
        route_operation("transact", &args).unwrap(),
        DsqpOperation::Rollback
    );
}

#[test]
fn route_transact_unknown_mode_returns_error() {
    let args = json!({"mode": "invalid"});
    let result = route_operation("transact", &args);
    assert!(result.is_err());
    assert!(result.is_err() && result.unwrap_err().contains("unknown transact mode"));
}

// ─── route_memory 分支 ───

#[test]
fn route_memory_remember_default() {
    let args = json!({});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Remember
    );
}

#[test]
fn route_memory_remember_explicit() {
    let args = json!({"action": "remember"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Remember
    );
}

#[test]
fn route_memory_store_alias() {
    // "store" 也是 Remember
    let args = json!({"action": "store"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Remember
    );
}

#[test]
fn route_memory_recall() {
    let args = json!({"action": "recall"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Recall
    );
}

#[test]
fn route_memory_search_alias() {
    let args = json!({"mode": "search"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Recall
    );
}

#[test]
fn route_memory_forget() {
    let args = json!({"action": "forget"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Forget
    );
}

#[test]
fn route_memory_delete_alias() {
    let args = json!({"action": "delete"});
    assert_eq!(
        route_operation("memory", &args).unwrap(),
        DsqpOperation::Forget
    );
}

#[test]
fn route_memory_unknown_action_defaults_remember() {
    // 产品契约已收紧：未知 action 明确拒绝（fail-closed），不再静默回退 remember
    let args = json!({"action": "nonexistent"});
    let err = route_operation("memory", &args).unwrap_err();
    assert!(err.contains("unknown memory action"), "应明确拒绝未知 action: {err}");
}

// ─── route_watch 分支 ───

#[test]
fn route_watch_observe_default() {
    let args = json!({});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Observe
    );
}

#[test]
fn route_watch_start_alias() {
    let args = json!({"action": "start"});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Observe
    );
}

#[test]
fn route_watch_push_alias() {
    let args = json!({"action": "push"});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Observe
    );
}

#[test]
fn route_watch_subscribe() {
    let args = json!({"action": "subscribe"});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Subscribe
    );
}

#[test]
fn route_watch_poll_alias() {
    let args = json!({"mode": "poll"});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Subscribe
    );
}

#[test]
fn route_watch_stop_maps_to_subscribe() {
    // "stop" → Subscribe（设计如此）
    let args = json!({"action": "stop"});
    assert_eq!(
        route_operation("watch", &args).unwrap(),
        DsqpOperation::Subscribe
    );
}

#[test]
fn route_watch_unknown_defaults_observe() {
    // 产品契约已收紧：未知 action 明确拒绝（fail-closed）
    let args = json!({"action": "invalid"});
    let err = route_operation("watch", &args).unwrap_err();
    assert!(err.contains("unknown watch action"), "应明确拒绝未知 action: {err}");
}

// ─── route_graph 分支（通过 route_operation("graph", ...) 间接测试）───

#[test]
fn route_graph_kg_path_query() {
    let args = json!({"subject": "s1", "predicates": ["p1"]});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgPathQuery
    );
}

#[test]
fn route_graph_kg_path_by_action() {
    let args = json!({"action": "kg_path"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgPathQuery
    );
}

#[test]
fn route_graph_kg_transitive_closure() {
    let args = json!({"subject": "s1", "max_depth": 3});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgTransitiveClosure
    );
}

#[test]
fn route_graph_kg_stats() {
    let args = json!({"action": "kg_stats"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgStats
    );
}

#[test]
fn route_graph_kg_forward_reason() {
    let args = json!({"action": "kg_reason"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgForwardReason
    );
}

#[test]
fn route_graph_kg_forward_reason_alt_spelling() {
    let args = json!({"action": "kg_forward_reason"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgForwardReason
    );
}

#[test]
fn route_graph_kg_query_default_with_subject() {
    // 有 subject 但无特殊参数 → 默认 KgQuery
    let args = json!({"subject": "s1"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgQuery
    );
}

#[test]
fn route_graph_kg_query_by_action_prefix() {
    // action 以 "kg" 开头但不匹配特定操作 → KgQuery
    let args = json!({"action": "kg_unknown"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::KgQuery
    );
}

#[test]
fn route_graph_query_degree() {
    let args = json!({"node": "n1"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphQueryDegree
    );
}

#[test]
fn route_graph_query_edge_by_src_dst() {
    let args = json!({"src": "a", "dst": "b"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphQueryEdge
    );
}

#[test]
fn route_graph_top_nodes() {
    let args = json!({"action": "top_nodes"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphTopNodes
    );
}

#[test]
fn route_graph_columnar_filter() {
    let args = json!({"column": "col1", "filter_op": "eq"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

#[test]
fn route_graph_columnar_filter_by_action() {
    let args = json!({"action": "columnar_filter"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

#[test]
fn route_graph_columnar_aggregate() {
    let args = json!({"column": "col1", "agg_type": "avg"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

#[test]
fn route_graph_columnar_aggregate_by_action() {
    let args = json!({"action": "columnar_aggregate"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

#[test]
fn route_graph_columnar_scan_default() {
    let args = json!({"column": "col1"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarScan
    );
}

#[test]
fn route_graph_columnar_scan_by_action_prefix() {
    let args = json!({"action": "columnar_unknown"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::ColumnarScan
    );
}

#[test]
fn route_graph_rag_search() {
    let args = json!({"action": "graph_rag_search"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagSearch
    );
}

#[test]
fn route_graph_rag_search_alias() {
    let args = json!({"action": "rag_search"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagSearch
    );
}

#[test]
fn route_graph_rag_communities() {
    let args = json!({"action": "graph_rag_communities"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagCommunities
    );
}

#[test]
fn route_graph_rag_communities_alias() {
    let args = json!({"action": "rag_communities"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagCommunities
    );
}

#[test]
fn route_graph_rag_batch_search() {
    let args = json!({"action": "graph_rag_batch_search"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagBatchSearch
    );
}

#[test]
fn route_graph_rag_batch_alias() {
    let args = json!({"action": "rag_batch"});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphRagBatchSearch
    );
}

#[test]
fn route_graph_default_returns_query_edge() {
    // 无任何匹配参数 → 默认 GraphQueryEdge
    let args: Value = json!({});
    assert_eq!(
        route_operation("graph", &args).unwrap(),
        DsqpOperation::GraphQueryEdge
    );
}

// ─── route_actuate 分支（通过 route_operation("actuate", ...) 间接测试）───

#[test]
fn route_actuate_default() {
    let args = json!({});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::Actuate
    );
}

#[test]
fn route_actuate_explicit() {
    let args = json!({"action": "actuate"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::Actuate
    );
}

#[test]
fn route_actuate_alt_index_build() {
    let args = json!({"action": "alt_index"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexBuild
    );
}

#[test]
fn route_actuate_build_index_alias() {
    let args = json!({"action": "build_index"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexBuild
    );
}

#[test]
fn route_actuate_alt_index_lookup() {
    let args = json!({"action": "alt_lookup"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexLookup
    );
}

#[test]
fn route_actuate_alt_index_lookup_alias() {
    let args = json!({"action": "alt_index_lookup"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexLookup
    );
}

#[test]
fn route_actuate_alt_index_stats() {
    let args = json!({"action": "alt_stats"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexStats
    );
}

#[test]
fn route_actuate_alt_index_stats_alias() {
    let args = json!({"action": "alt_index_stats"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AltIndexStats
    );
}

#[test]
fn route_actuate_camal_tune() {
    let args = json!({"action": "camal_tune"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::CamalTune
    );
}

#[test]
fn route_actuate_tune_alias() {
    let args = json!({"action": "tune"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::CamalTune
    );
}

#[test]
fn route_actuate_camal_status() {
    let args = json!({"action": "camal_status"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::CamalStatus
    );
}

#[test]
fn route_actuate_vector_compact() {
    let args = json!({"action": "compact"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::VectorCompact
    );
}

#[test]
fn route_actuate_vector_compact_alias() {
    let args = json!({"action": "vector_compact"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::VectorCompact
    );
}

#[test]
fn route_actuate_vector_merge() {
    let args = json!({"action": "merge"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::VectorMerge
    );
}

#[test]
fn route_actuate_vector_merge_alias() {
    let args = json!({"action": "vector_merge"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::VectorMerge
    );
}

#[test]
fn route_actuate_create_view() {
    let args = json!({"action": "create_view"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::CreateView
    );
}

#[test]
fn route_actuate_drop_view() {
    let args = json!({"action": "drop_view"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::DropView
    );
}

#[test]
fn route_actuate_query_view() {
    let args = json!({"action": "query_view"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::QueryView
    );
}

#[test]
fn route_actuate_auto_embed_config() {
    let args = json!({"action": "auto_embed_config"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AutoEmbedConfig
    );
}

#[test]
fn route_actuate_embed_config_alias() {
    let args = json!({"action": "embed_config"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AutoEmbedConfig
    );
}

#[test]
fn route_actuate_auto_embed_status() {
    let args = json!({"action": "auto_embed_status"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AutoEmbedStatus
    );
}

#[test]
fn route_actuate_embed_status_alias() {
    let args = json!({"action": "embed_status"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::AutoEmbedStatus
    );
}

#[test]
fn route_actuate_graph_rag_insert() {
    let args = json!({"action": "graph_rag_insert"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::GraphRagInsert
    );
}

#[test]
fn route_actuate_rag_insert_alias() {
    let args = json!({"action": "rag_insert"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::GraphRagInsert
    );
}

#[test]
fn route_actuate_diskann_search() {
    let args = json!({"action": "diskann_search"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::DiskAnnSearch
    );
}

#[test]
fn route_actuate_dedup_vector() {
    let args = json!({"action": "dedup_vector"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::DedupVector
    );
}

#[test]
fn route_actuate_batch_vector_search() {
    let args = json!({"action": "batch_vector_search"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::BatchVectorSearch
    );
}

#[test]
fn route_actuate_vector_range_search() {
    let args = json!({"action": "vector_range_search"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::VectorRangeSearch
    );
}

#[test]
fn route_actuate_columnar_create() {
    let args = json!({"action": "columnar_create"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::ColumnarCreate
    );
}

#[test]
fn route_actuate_unknown_defaults_actuate() {
    let args = json!({"action": "totally_unknown"});
    assert_eq!(
        route_operation("actuate", &args).unwrap(),
        DsqpOperation::Actuate
    );
}
