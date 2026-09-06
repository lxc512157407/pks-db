//! mcp::server::tools_route 覆盖率驱动集成测试
//!
//! 对标源文件：src/dsqp/server/tools_route.rs（9 高层 op → 60 内部 DsqpOperation 路由）
//! 覆盖全部 9 个路由函数的所有分支：
//! - route_operation（9 op + 未知 op 错误）
//! - route_insert（KgAddTriple / GraphAddEdge / Upsert / ColumnarInsert / Insert）
//! - route_query（HybridSearch / VectorSearch / TextSearch / Aggregate / DedupFind / Columnar×3 / Select）
//! - route_delete（Forget / DropView / Delete）
//! - route_transact（Saga/Pipeline/Begin/Commit/Rollback + 未知错误）
//! - route_memory（Remember/Recall/Forget + 别名 + fallback）
//! - route_watch（Observe/Subscribe + 别名 + fallback）
//! - route_graph（Kg×5 / GraphQueryDegree/Edge/TopNodes / Columnar×3 / GraphRag×3 + fallback）
//! - route_actuate（~20 action 别名 + fallback）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。
//! 使用 serde_json::json! 构造参数，断言精确 DsqpOperation 变体。

use serde_json::{Value, json};
use crate::dsqp_test_support::{dsqp_error_text, is_dsqp_error};

use crate::mcp::server::tools_route::{
    route_actuate, route_delete, route_graph, route_insert, route_memory, route_operation,
    route_query, route_transact, route_watch,
};
use crate::protocol::DsqpOperation;

/// 辅助：构造空 JSON 对象。
fn empty() -> Value {
    json!({})
}

// ====================================================================
// route_operation — 顶层分发（9 op + 未知 op）
// ====================================================================

/// 未知 op 返回错误，消息列出所有合法操作名。
#[test]
fn route_operation_unknown_returns_error() {
    // Arrange
    let args = empty();

    // Act
    let result = route_operation("not_a_real_op", &args);

    // Assert
    assert!(result.is_err()); // v1.6 envelope
    let msg = result.unwrap_err();
    assert!(
        msg.contains("unknown operation"),
        "应提示 unknown operation，实际: {msg}"
    );
    assert!(msg.contains("not_a_real_op"), "错误应回显未知 op 名");
    // 错误消息应列出合法操作（用户友好）
    for legal in [
        "insert", "query", "update", "delete", "transact", "memory", "watch", "graph", "actuate",
    ] {
        assert!(msg.contains(legal), "错误应列出合法操作 {legal}");
    }
}

/// route_operation 正确分发 9 个合法 op（空参数走各自 fallback）。
#[test]
fn route_operation_dispatches_nine_known_ops() {
    // Arrange + Act + Assert — 每个 op 至少能返回 Ok
    let cases = [
        ("insert", DsqpOperation::Insert),
        ("query", DsqpOperation::Select),
        ("update", DsqpOperation::Update),
        ("delete", DsqpOperation::Delete),
        ("transact", DsqpOperation::Saga), // 默认 saga
        ("memory", DsqpOperation::Remember),
        ("watch", DsqpOperation::Observe),
        ("graph", DsqpOperation::GraphQueryEdge), // 空参数 fallback
        ("actuate", DsqpOperation::Actuate),
    ];

    for (op, expected) in cases {
        let result =
            route_operation(op, &empty()).unwrap_or_else(|e| panic!("op={op} 路由失败: {e}"));
        assert_eq!(result, expected, "op={op} 默认路由应返回 {expected:?}");
    }
}

// ====================================================================
// route_insert
// ====================================================================

/// insert 默认返回 Insert。
#[test]
fn route_insert_default_is_insert() {
    assert_eq!(route_insert(&empty()).unwrap(), DsqpOperation::Insert);
}

/// kg=true + subject → KgAddTriple。
#[test]
fn route_insert_kg_triple() {
    let args = json!({"kg": true, "subject": "s1"});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::KgAddTriple);
}

/// _type=triple + subject → KgAddTriple（显式类型判断）。
#[test]
fn route_insert_type_triple() {
    let args = json!({"_type": "triple", "subject": "s1"});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::KgAddTriple);
}

/// src+dst → GraphAddEdge（优先级低于 kg）。
#[test]
fn route_insert_graph_add_edge() {
    let args = json!({"src": "a", "dst": "b"});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::GraphAddEdge);
}

/// kg=true 但无 subject → 不触发 KgAddTriple，降级（src+dst 优先）→ GraphAddEdge。
#[test]
fn route_insert_kg_without_subject_falls_through() {
    let args = json!({"kg": true, "src": "a", "dst": "b"});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::GraphAddEdge);
}

/// upsert=true → Upsert。
#[test]
fn route_insert_upsert() {
    let args = json!({"upsert": true});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::Upsert);
}

/// columnar=true → ColumnarInsert。
#[test]
fn route_insert_columnar() {
    let args = json!({"columnar": true});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::ColumnarInsert);
}

/// 优先级顺序：kg(subject) > src+dst > upsert > columnar > insert。
#[test]
fn route_insert_priority_kg_over_edge() {
    // kg+subject 同时有 src+dst → KgAddTriple 优先
    let args = json!({"kg": true, "subject": "s", "src": "a", "dst": "b"});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::KgAddTriple);
}

#[test]
fn route_insert_priority_edge_over_upsert() {
    // src+dst 同时 upsert=true → GraphAddEdge 优先
    let args = json!({"src": "a", "dst": "b", "upsert": true});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::GraphAddEdge);
}

#[test]
fn route_insert_priority_upsert_over_columnar() {
    let args = json!({"upsert": true, "columnar": true});
    assert_eq!(route_insert(&args).unwrap(), DsqpOperation::Upsert);
}

// ====================================================================
// route_query
// ====================================================================

/// query 默认返回 Select。
#[test]
fn route_query_default_is_select() {
    assert_eq!(route_query(&empty()).unwrap(), DsqpOperation::Select);
}

/// vector+query_text → HybridSearch。
#[test]
fn route_query_hybrid_search() {
    let args = json!({"vector": [1.0, 2.0], "query_text": "hello"});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::HybridSearch);
}

/// 只有 vector → VectorSearch。
#[test]
fn route_query_vector_search() {
    let args = json!({"vector": [1.0, 2.0]});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::VectorSearch);
}

/// 只有 query_text → TextSearch。
#[test]
fn route_query_text_search() {
    let args = json!({"query_text": "hello"});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::TextSearch);
}

/// aggregate 存在 → Aggregate。
#[test]
fn route_query_aggregate() {
    let args = json!({"aggregate": "sum"});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::Aggregate);
}

/// dedup_threshold 存在 → DedupFind。
#[test]
fn route_query_dedup_find() {
    let args = json!({"dedup_threshold": 0.9});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::DedupFind);
}

/// columnar=true + filter_op → ColumnarFilter。
#[test]
fn route_query_columnar_filter() {
    let args = json!({"columnar": true, "filter_op": "gt"});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::ColumnarFilter);
}

/// columnar=true + agg_type → ColumnarAggregate。
#[test]
fn route_query_columnar_aggregate() {
    let args = json!({"columnar": true, "agg_type": "avg"});
    assert_eq!(
        route_query(&args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

/// columnar=true 无 filter/agg → ColumnarScan。
#[test]
fn route_query_columnar_scan() {
    let args = json!({"columnar": true});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::ColumnarScan);
}

/// 优先级：hybrid(vector+text) > vector > text > aggregate > dedup > columnar。
#[test]
fn route_query_priority_hybrid_over_vector() {
    let args = json!({"vector": [1.0], "query_text": "x", "aggregate": "sum"});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::HybridSearch);
}

#[test]
fn route_query_priority_aggregate_over_dedup() {
    let args = json!({"aggregate": "sum", "dedup_threshold": 0.5});
    assert_eq!(route_query(&args).unwrap(), DsqpOperation::Aggregate);
}

// ====================================================================
// route_delete
// ====================================================================

/// delete 默认返回 Delete。
#[test]
fn route_delete_default_is_delete() {
    assert_eq!(route_delete(&empty()).unwrap(), DsqpOperation::Delete);
}

/// action=forget → Forget。
#[test]
fn route_delete_forget() {
    let args = json!({"action": "forget"});
    assert_eq!(route_delete(&args).unwrap(), DsqpOperation::Forget);
}

/// view 存在 → DropView。
#[test]
fn route_delete_drop_view_via_view_field() {
    let args = json!({"view": "my_view"});
    assert_eq!(route_delete(&args).unwrap(), DsqpOperation::DropView);
}

/// action=drop_view → DropView。
#[test]
fn route_delete_drop_view_via_action() {
    let args = json!({"action": "drop_view"});
    assert_eq!(route_delete(&args).unwrap(), DsqpOperation::DropView);
}

/// 优先级：forget > drop_view。
#[test]
fn route_delete_priority_forget_over_drop_view() {
    let args = json!({"action": "forget", "view": "v"});
    assert_eq!(route_delete(&args).unwrap(), DsqpOperation::Forget);
}

// ====================================================================
// route_transact
// ====================================================================

/// 5 个合法 mode 各自返回对应 op。
#[test]
fn route_transact_all_modes() {
    let cases = [
        ("saga", DsqpOperation::Saga),
        ("pipeline", DsqpOperation::Pipeline),
        ("begin", DsqpOperation::Begin),
        ("commit", DsqpOperation::Commit),
        ("rollback", DsqpOperation::Rollback),
    ];
    for (mode, expected) in cases {
        let args = json!({"mode": mode});
        let result = route_transact(&args).unwrap_or_else(|e| panic!("mode={mode} 失败: {e}"));
        assert_eq!(result, expected, "mode={mode}");
    }
}

/// 缺省 mode 默认 saga。
#[test]
fn route_transact_default_is_saga() {
    assert_eq!(route_transact(&empty()).unwrap(), DsqpOperation::Saga);
}

/// 未知 mode 返回错误，消息列出合法 mode。
#[test]
fn route_transact_unknown_mode_returns_error() {
    let args = json!({"mode": "unknown"});
    let result = route_transact(&args);
    assert!(result.is_err()); // v1.6 envelope
    let msg = result.unwrap_err();
    assert!(msg.contains("unknown transact mode"));
    assert!(msg.contains("unknown"));
    for m in ["saga", "pipeline", "begin", "commit", "rollback"] {
        assert!(msg.contains(m), "错误应列出合法 mode {m}");
    }
}

// ====================================================================
// route_memory
// ====================================================================

/// remember/store → Remember。
#[test]
fn route_memory_remember_aliases() {
    for action in ["remember", "store"] {
        let args = json!({"action": action});
        assert_eq!(
            route_memory(&args).unwrap(),
            DsqpOperation::Remember,
            "action={action}"
        );
    }
}

/// recall/search → Recall。
#[test]
fn route_memory_recall_aliases() {
    for action in ["recall", "search"] {
        let args = json!({"action": action});
        assert_eq!(
            route_memory(&args).unwrap(),
            DsqpOperation::Recall,
            "action={action}"
        );
    }
}

/// forget/delete → Forget。
#[test]
fn route_memory_forget_aliases() {
    for action in ["forget", "delete"] {
        let args = json!({"action": action});
        assert_eq!(
            route_memory(&args).unwrap(),
            DsqpOperation::Forget,
            "action={action}"
        );
    }
}

/// mode 字段作为 action 的 fallback 来源。
#[test]
fn route_memory_uses_mode_as_fallback() {
    let args = json!({"mode": "recall"});
    assert_eq!(route_memory(&args).unwrap(), DsqpOperation::Recall);
}

/// 缺省 action 默认 Remember。
#[test]
fn route_memory_default_is_remember() {
    assert_eq!(route_memory(&empty()).unwrap(), DsqpOperation::Remember);
}

/// 未知 action fallback 到 Remember。
#[test]
fn route_memory_unknown_falls_back_to_remember() {
    // 产品契约已收紧：未知 action 明确拒绝（fail-closed），不再静默回退
    let args = json!({"action": "weird"});
    let err = route_memory(&args).unwrap_err();
    assert!(err.contains("unknown memory action"), "应明确拒绝: {err}");
}

// ====================================================================
// route_watch
// ====================================================================

/// observe/start/push → Observe。
#[test]
fn route_watch_observe_aliases() {
    for action in ["observe", "start", "push"] {
        let args = json!({"action": action});
        assert_eq!(
            route_watch(&args).unwrap(),
            DsqpOperation::Observe,
            "action={action}"
        );
    }
}

/// subscribe/poll → Subscribe。
#[test]
fn route_watch_subscribe_aliases() {
    for action in ["subscribe", "poll"] {
        let args = json!({"action": action});
        assert_eq!(
            route_watch(&args).unwrap(),
            DsqpOperation::Subscribe,
            "action={action}"
        );
    }
}

/// stop → Subscribe（语义：停止订阅）。
#[test]
fn route_watch_stop_returns_subscribe() {
    let args = json!({"action": "stop"});
    assert_eq!(route_watch(&args).unwrap(), DsqpOperation::Subscribe);
}

/// mode 字段作为 fallback 来源。
#[test]
fn route_watch_uses_mode_as_fallback() {
    let args = json!({"mode": "subscribe"});
    assert_eq!(route_watch(&args).unwrap(), DsqpOperation::Subscribe);
}

/// 缺省 action 默认 Observe。
#[test]
fn route_watch_default_is_observe() {
    assert_eq!(route_watch(&empty()).unwrap(), DsqpOperation::Observe);
}

/// 未知 action fallback 到 Observe。
#[test]
fn route_watch_unknown_falls_back_to_observe() {
    // 产品契约已收紧：未知 action 明确拒绝（fail-closed），不再静默回退
    let args = json!({"action": "weird"});
    let err = route_watch(&args).unwrap_err();
    assert!(err.contains("unknown watch action"), "应明确拒绝: {err}");
}

// ====================================================================
// route_graph（最复杂：6 个分支族）
// ====================================================================

/// subject 存在 + predicates → KgPathQuery。
#[test]
fn route_graph_kg_path_query() {
    let args = json!({"subject": "s", "predicates": ["knows"]});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgPathQuery);
}

/// action=kg_path → KgPathQuery。
#[test]
fn route_graph_kg_path_via_action() {
    let args = json!({"action": "kg_path"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgPathQuery);
}

/// subject + max_depth → KgTransitiveClosure。
#[test]
fn route_graph_kg_transitive_closure() {
    let args = json!({"subject": "s", "max_depth": 3});
    assert_eq!(
        route_graph(&args).unwrap(),
        DsqpOperation::KgTransitiveClosure
    );
}

/// action=kg_stats → KgStats。
#[test]
fn route_graph_kg_stats() {
    let args = json!({"action": "kg_stats"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgStats);
}

/// action=kg_reason / kg_forward_reason → KgForwardReason。
#[test]
fn route_graph_kg_forward_reason_aliases() {
    for action in ["kg_reason", "kg_forward_reason"] {
        let args = json!({"action": action});
        assert_eq!(
            route_graph(&args).unwrap(),
            DsqpOperation::KgForwardReason,
            "action={action}"
        );
    }
}

/// subject 存在无其他特征 → KgQuery（KG 默认）。
#[test]
fn route_graph_kg_query_default() {
    let args = json!({"subject": "s"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgQuery);
}

/// action 以 "kg" 开头（无 subject）→ 仍走 KG 分支 → KgQuery。
#[test]
fn route_graph_kg_prefix_action_without_subject() {
    let args = json!({"action": "kg_something"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgQuery);
}

/// node 存在 → GraphQueryDegree。
#[test]
fn route_graph_query_degree() {
    let args = json!({"node": "n1"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::GraphQueryDegree);
}

/// src+dst → GraphQueryEdge。
#[test]
fn route_graph_query_edge() {
    let args = json!({"src": "a", "dst": "b"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::GraphQueryEdge);
}

/// action=top_nodes → GraphTopNodes。
#[test]
fn route_graph_top_nodes() {
    let args = json!({"action": "top_nodes"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::GraphTopNodes);
}

/// column 存在 + filter_op → ColumnarFilter。
#[test]
fn route_graph_columnar_filter_via_column() {
    let args = json!({"column": "c", "filter_op": "gt"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::ColumnarFilter);
}

/// action=columnar_filter → ColumnarFilter。
#[test]
fn route_graph_columnar_filter_via_action() {
    let args = json!({"action": "columnar_filter"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::ColumnarFilter);
}

/// column + agg_type → ColumnarAggregate。
#[test]
fn route_graph_columnar_aggregate_via_column() {
    let args = json!({"column": "c", "agg_type": "avg"});
    assert_eq!(
        route_graph(&args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

/// action=columnar_aggregate → ColumnarAggregate。
#[test]
fn route_graph_columnar_aggregate_via_action() {
    let args = json!({"action": "columnar_aggregate"});
    assert_eq!(
        route_graph(&args).unwrap(),
        DsqpOperation::ColumnarAggregate
    );
}

/// column 存在无 filter/agg → ColumnarScan。
#[test]
fn route_graph_columnar_scan_via_column() {
    let args = json!({"column": "c"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::ColumnarScan);
}

/// action=columnar_scan → ColumnarScan。
#[test]
fn route_graph_columnar_scan_via_action() {
    let args = json!({"action": "columnar_scan"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::ColumnarScan);
}

/// graph_rag_search / rag_search → GraphRagSearch。
#[test]
fn route_graph_rag_search_aliases() {
    for action in ["graph_rag_search", "rag_search"] {
        let args = json!({"action": action});
        assert_eq!(
            route_graph(&args).unwrap(),
            DsqpOperation::GraphRagSearch,
            "action={action}"
        );
    }
}

/// graph_rag_communities / rag_communities → GraphRagCommunities。
#[test]
fn route_graph_rag_communities_aliases() {
    for action in ["graph_rag_communities", "rag_communities"] {
        let args = json!({"action": action});
        assert_eq!(
            route_graph(&args).unwrap(),
            DsqpOperation::GraphRagCommunities,
            "action={action}"
        );
    }
}

/// graph_rag_batch_search / rag_batch → GraphRagBatchSearch。
#[test]
fn route_graph_rag_batch_search_aliases() {
    for action in ["graph_rag_batch_search", "rag_batch"] {
        let args = json!({"action": action});
        assert_eq!(
            route_graph(&args).unwrap(),
            DsqpOperation::GraphRagBatchSearch,
            "action={action}"
        );
    }
}

/// 空参数 fallback 到 GraphQueryEdge。
#[test]
fn route_graph_default_fallback_is_graph_query_edge() {
    assert_eq!(
        route_graph(&empty()).unwrap(),
        DsqpOperation::GraphQueryEdge
    );
}

/// 未知 action 无其他特征 fallback 到 GraphQueryEdge。
#[test]
fn route_graph_unknown_action_falls_back_to_edge() {
    let args = json!({"action": "unknown_thing"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::GraphQueryEdge);
}

/// 优先级：subject(KG) > node > src+dst > top_nodes > columnar > rag。
#[test]
fn route_graph_priority_subject_over_node() {
    let args = json!({"subject": "s", "node": "n"});
    assert_eq!(route_graph(&args).unwrap(), DsqpOperation::KgQuery);
}

// ====================================================================
// route_actuate（~20 action 别名）
// ====================================================================

/// actuate/空 action → Actuate。
#[test]
fn route_actuate_default_is_actuate() {
    assert_eq!(route_actuate(&empty()).unwrap(), DsqpOperation::Actuate);
    let args = json!({"action": "actuate"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::Actuate);
}

/// alt_index/build_index → AltIndexBuild。
#[test]
fn route_actuate_alt_index_build_aliases() {
    for action in ["alt_index", "build_index"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::AltIndexBuild,
            "action={action}"
        );
    }
}

/// alt_lookup/alt_index_lookup → AltIndexLookup。
#[test]
fn route_actuate_alt_index_lookup_aliases() {
    for action in ["alt_lookup", "alt_index_lookup"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::AltIndexLookup,
            "action={action}"
        );
    }
}

/// alt_stats/alt_index_stats → AltIndexStats。
#[test]
fn route_actuate_alt_index_stats_aliases() {
    for action in ["alt_stats", "alt_index_stats"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::AltIndexStats,
            "action={action}"
        );
    }
}

/// camal_tune/tune → CamalTune。
#[test]
fn route_actuate_camal_tune_aliases() {
    for action in ["camal_tune", "tune"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::CamalTune,
            "action={action}"
        );
    }
}

/// camal_status → CamalStatus。
#[test]
fn route_actuate_camal_status() {
    let args = json!({"action": "camal_status"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::CamalStatus);
}

/// compact/vector_compact → VectorCompact。
#[test]
fn route_actuate_vector_compact_aliases() {
    for action in ["compact", "vector_compact"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::VectorCompact,
            "action={action}"
        );
    }
}

/// merge/vector_merge → VectorMerge。
#[test]
fn route_actuate_vector_merge_aliases() {
    for action in ["merge", "vector_merge"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::VectorMerge,
            "action={action}"
        );
    }
}

/// 视图操作别名。
#[test]
fn route_actuate_view_operations() {
    let cases = [
        ("create_view", DsqpOperation::CreateView),
        ("drop_view", DsqpOperation::DropView),
        ("query_view", DsqpOperation::QueryView),
    ];
    for (action, expected) in cases {
        let args = json!({"action": action});
        assert_eq!(route_actuate(&args).unwrap(), expected, "action={action}");
    }
}

/// auto-embed 别名。
#[test]
fn route_actuate_auto_embed_aliases() {
    let cases = [
        ("auto_embed_config", DsqpOperation::AutoEmbedConfig),
        ("embed_config", DsqpOperation::AutoEmbedConfig),
        ("auto_embed_status", DsqpOperation::AutoEmbedStatus),
        ("embed_status", DsqpOperation::AutoEmbedStatus),
    ];
    for (action, expected) in cases {
        let args = json!({"action": action});
        assert_eq!(route_actuate(&args).unwrap(), expected, "action={action}");
    }
}

/// graph_rag_insert/rag_insert → GraphRagInsert。
#[test]
fn route_actuate_graph_rag_insert_aliases() {
    for action in ["graph_rag_insert", "rag_insert"] {
        let args = json!({"action": action});
        assert_eq!(
            route_actuate(&args).unwrap(),
            DsqpOperation::GraphRagInsert,
            "action={action}"
        );
    }
}

/// diskann_search → DiskAnnSearch。
#[test]
fn route_actuate_diskann_search() {
    let args = json!({"action": "diskann_search"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::DiskAnnSearch);
}

/// dedup_vector → DedupVector。
#[test]
fn route_actuate_dedup_vector() {
    let args = json!({"action": "dedup_vector"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::DedupVector);
}

/// batch_vector_search → BatchVectorSearch。
#[test]
fn route_actuate_batch_vector_search() {
    let args = json!({"action": "batch_vector_search"});
    assert_eq!(
        route_actuate(&args).unwrap(),
        DsqpOperation::BatchVectorSearch
    );
}

/// vector_range_search → VectorRangeSearch。
#[test]
fn route_actuate_vector_range_search() {
    let args = json!({"action": "vector_range_search"});
    assert_eq!(
        route_actuate(&args).unwrap(),
        DsqpOperation::VectorRangeSearch
    );
}

/// columnar_create → ColumnarCreate。
#[test]
fn route_actuate_columnar_create() {
    let args = json!({"action": "columnar_create"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::ColumnarCreate);
}

/// 未知 action fallback 到 Actuate。
#[test]
fn route_actuate_unknown_falls_back_to_actuate() {
    let args = json!({"action": "totally_unknown"});
    assert_eq!(route_actuate(&args).unwrap(), DsqpOperation::Actuate);
}

// ====================================================================
// 不变量（proptest）— 路由纯函数性（相同输入恒定输出）
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：route_operation 是纯函数，相同 (op, args) 恒返回相同结果。
    #[test]
    fn route_operation_is_pure_function(
        seed in 0u32..50,
    ) {
        // Arrange — 用 seed 选一组确定 (op, args)
        let cases = [("insert", json!({"upsert": true}), DsqpOperation::Upsert),
            ("query", json!({"vector": [1.0]}), DsqpOperation::VectorSearch),
            ("delete", json!({"action": "forget"}), DsqpOperation::Forget),
            ("transact", json!({"mode": "begin"}), DsqpOperation::Begin),
            ("graph", json!({"node": "n"}), DsqpOperation::GraphQueryDegree)];
        let (op, args, expected) = cases[(seed as usize) % cases.len()].clone();

        // Act — 调用两次
        let r1 = route_operation(op, &args);
        let r2 = route_operation(op, &args);

        // Assert — 两次结果完全相同
        prop_assert_eq!(&r1, &r2, "纯函数：相同输入应相同输出");
        prop_assert_eq!(r1.unwrap(), expected);
    }

    /// 不变量：route_query 中 vector 字段存在（无论值）恒触发向量相关搜索。
    #[test]
    fn route_query_vector_presence_determines_vector_op(
        has_text in proptest::bool::ANY,
    ) {
        // Arrange
        let mut args = json!({"vector": [0.1, 0.2]});
        if has_text {
            args["query_text"] = json!("t");
        }

        // Act
        let result = route_query(&args).unwrap();

        // Assert — 有 vector 时一定是 Hybrid 或 Vector 搜索，不会是 Select
        prop_assert!(
            matches!(result, DsqpOperation::HybridSearch | DsqpOperation::VectorSearch),
            "vector 存在时应路由到 Hybrid/Vector 搜索，实际 {:?}",
            result
        );
    }
}
