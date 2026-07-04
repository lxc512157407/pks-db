/// 覆盖率驱动测试：src/protocol/operation.rs
///
/// 覆盖 DsqpOperation 的 66 个变体的 Display + all_operation_names + serde 序列化/反序列化：
/// - all_operation_names 数量 == 变体数量
/// - 每个变体 Display 输出 == all_operation_names 对应条目
/// - serde rename 特殊处理（VectorSearch/TextSearch/HybridSearch/DiskAnnSearch 无下划线）
/// - serde alias 向后兼容（旧 snake_case 形式可反序列化）
/// - Display 与 serde serialize 一致性
use pks_db::protocol::DsqpOperation;

// =========================================================================
// all_operation_names 数量一致性
// =========================================================================

#[test]
fn all_operation_names_count_matches_variants() {
    let names = DsqpOperation::all_operation_names();
    // 枚举有 66 个变体（W8 BulkInsert/BulkUpsert + v3.5 AutoEmbed 执行路径）
    assert_eq!(names.len(), 66, "all_operation_names 应返回 66 个名称");
}

#[test]
fn all_operation_names_no_duplicates() {
    let names = DsqpOperation::all_operation_names();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    let before = sorted.len();
    sorted.dedup();
    let after = sorted.len();
    assert_eq!(before, after, "all_operation_names 不应有重复项");
}

// =========================================================================
// Display — 基础操作
// =========================================================================

#[test]
fn display_crud_operations() {
    assert_eq!(DsqpOperation::Select.to_string(), "select");
    assert_eq!(DsqpOperation::Insert.to_string(), "insert");
    assert_eq!(DsqpOperation::Upsert.to_string(), "upsert");
    assert_eq!(DsqpOperation::Update.to_string(), "update");
    assert_eq!(DsqpOperation::Delete.to_string(), "delete");
    assert_eq!(DsqpOperation::Aggregate.to_string(), "aggregate");
}

#[test]
fn display_search_operations_no_underscore() {
    // A-82-1: 这些变体 Display 输出无下划线
    assert_eq!(DsqpOperation::VectorSearch.to_string(), "vectorsearch");
    assert_eq!(DsqpOperation::TextSearch.to_string(), "textsearch");
    assert_eq!(DsqpOperation::HybridSearch.to_string(), "hybridsearch");
}

#[test]
fn display_diskann_search_no_underscore() {
    assert_eq!(DsqpOperation::DiskAnnSearch.to_string(), "diskann_search");
}

#[test]
fn display_transaction_operations() {
    assert_eq!(DsqpOperation::Begin.to_string(), "begin");
    assert_eq!(DsqpOperation::Commit.to_string(), "commit");
    assert_eq!(DsqpOperation::Rollback.to_string(), "rollback");
}

#[test]
fn display_dedup_operations() {
    assert_eq!(DsqpOperation::DedupCheck.to_string(), "dedup_check");
    assert_eq!(DsqpOperation::DedupFind.to_string(), "dedup_find");
    assert_eq!(DsqpOperation::DedupVector.to_string(), "dedup_vector");
}

#[test]
fn display_graph_operations() {
    assert_eq!(DsqpOperation::GraphAddEdge.to_string(), "graph_add_edge");
    assert_eq!(
        DsqpOperation::GraphQueryEdge.to_string(),
        "graph_query_edge"
    );
    assert_eq!(
        DsqpOperation::GraphQueryDegree.to_string(),
        "graph_query_degree"
    );
    assert_eq!(DsqpOperation::GraphTopNodes.to_string(), "graph_top_nodes");
}

#[test]
fn display_kg_operations() {
    assert_eq!(DsqpOperation::KgAddTriple.to_string(), "kg_add_triple");
    assert_eq!(DsqpOperation::KgQuery.to_string(), "kg_query");
    assert_eq!(DsqpOperation::KgPathQuery.to_string(), "kg_path_query");
    assert_eq!(
        DsqpOperation::KgTransitiveClosure.to_string(),
        "kg_transitive_closure"
    );
    assert_eq!(
        DsqpOperation::KgForwardReason.to_string(),
        "kg_forward_reason"
    );
    assert_eq!(DsqpOperation::KgStats.to_string(), "kg_stats");
}

#[test]
fn display_columnar_operations() {
    assert_eq!(DsqpOperation::ColumnarCreate.to_string(), "columnar_create");
    assert_eq!(DsqpOperation::ColumnarInsert.to_string(), "columnar_insert");
    assert_eq!(DsqpOperation::ColumnarScan.to_string(), "columnar_scan");
    assert_eq!(
        DsqpOperation::ColumnarAggregate.to_string(),
        "columnar_aggregate"
    );
    assert_eq!(DsqpOperation::ColumnarFilter.to_string(), "columnar_filter");
}

#[test]
fn display_vector_operations() {
    assert_eq!(DsqpOperation::VectorCompact.to_string(), "vector_compact");
    assert_eq!(
        DsqpOperation::VectorRangeSearch.to_string(),
        "vector_range_search"
    );
    assert_eq!(
        DsqpOperation::BatchVectorSearch.to_string(),
        "batch_vector_search"
    );
    assert_eq!(DsqpOperation::VectorMerge.to_string(), "vector_merge");
    assert_eq!(DsqpOperation::VectorStats.to_string(), "vector_stats");
}

#[test]
fn display_view_operations() {
    assert_eq!(DsqpOperation::CreateView.to_string(), "create_view");
    assert_eq!(DsqpOperation::DropView.to_string(), "drop_view");
    assert_eq!(DsqpOperation::QueryView.to_string(), "query_view");
}

#[test]
fn display_alt_camal_operations() {
    assert_eq!(DsqpOperation::AltIndexBuild.to_string(), "alt_index_build");
    assert_eq!(
        DsqpOperation::AltIndexLookup.to_string(),
        "alt_index_lookup"
    );
    assert_eq!(DsqpOperation::AltIndexStats.to_string(), "alt_index_stats");
    assert_eq!(DsqpOperation::CamalTune.to_string(), "camal_tune");
    assert_eq!(DsqpOperation::CamalStatus.to_string(), "camal_status");
}

#[test]
fn display_autoembed_graphrag_operations() {
    assert_eq!(
        DsqpOperation::AutoEmbedConfig.to_string(),
        "auto_embed_config"
    );
    assert_eq!(
        DsqpOperation::AutoEmbedStatus.to_string(),
        "auto_embed_status"
    );
    assert_eq!(
        DsqpOperation::GraphRagInsert.to_string(),
        "graph_rag_insert"
    );
    assert_eq!(
        DsqpOperation::GraphRagSearch.to_string(),
        "graph_rag_search"
    );
    assert_eq!(
        DsqpOperation::GraphRagCommunities.to_string(),
        "graph_rag_communities"
    );
    assert_eq!(
        DsqpOperation::GraphRagBatchSearch.to_string(),
        "graph_rag_batch_search"
    );
}

#[test]
fn display_misc_operations() {
    assert_eq!(DsqpOperation::Observe.to_string(), "observe");
    assert_eq!(DsqpOperation::Actuate.to_string(), "actuate");
    assert_eq!(DsqpOperation::Subscribe.to_string(), "subscribe");
    assert_eq!(DsqpOperation::Remember.to_string(), "remember");
    assert_eq!(DsqpOperation::Recall.to_string(), "recall");
    assert_eq!(DsqpOperation::Forget.to_string(), "forget");
    assert_eq!(DsqpOperation::Saga.to_string(), "saga");
    assert_eq!(DsqpOperation::Pipeline.to_string(), "pipeline");
    assert_eq!(DsqpOperation::Call.to_string(), "call");
    assert_eq!(DsqpOperation::Backup.to_string(), "backup");
    assert_eq!(DsqpOperation::Restore.to_string(), "restore");
    assert_eq!(DsqpOperation::DropTable.to_string(), "drop_table");
    assert_eq!(DsqpOperation::Metrics.to_string(), "metrics");
}

// =========================================================================
// Display ↔ all_operation_names 一致性
// =========================================================================

#[test]
fn every_display_output_exists_in_all_operation_names() {
    let names = DsqpOperation::all_operation_names();
    let all_variants = all_variants_list();
    assert_eq!(
        all_variants.len(),
        names.len(),
        "变体数量应与 all_operation_names 长度一致"
    );
    for (i, variant) in all_variants.iter().enumerate() {
        let display = variant.to_string();
        assert_eq!(
            display, names[i],
            "Display 输出 '{display}' 应等于 all_operation_names[{i}] = '{}'",
            names[i]
        );
    }
}

// =========================================================================
// serde 序列化/反序列化
// =========================================================================

#[test]
fn serde_serialize_select() {
    let json = serde_json::to_string(&DsqpOperation::Select).unwrap();
    assert_eq!(json, "\"select\"");
}

#[test]
fn serde_serialize_vectorsearch_no_underscore() {
    let json = serde_json::to_string(&DsqpOperation::VectorSearch).unwrap();
    assert_eq!(json, "\"vectorsearch\"");
}

#[test]
fn serde_serialize_textsearch_no_underscore() {
    let json = serde_json::to_string(&DsqpOperation::TextSearch).unwrap();
    assert_eq!(json, "\"textsearch\"");
}

#[test]
fn serde_serialize_hybridsearch_no_underscore() {
    let json = serde_json::to_string(&DsqpOperation::HybridSearch).unwrap();
    assert_eq!(json, "\"hybridsearch\"");
}

#[test]
fn serde_serialize_diskann_search() {
    let json = serde_json::to_string(&DsqpOperation::DiskAnnSearch).unwrap();
    assert_eq!(json, "\"diskann_search\"");
}

#[test]
fn serde_serialize_dedup_check_snake_case() {
    let json = serde_json::to_string(&DsqpOperation::DedupCheck).unwrap();
    assert_eq!(json, "\"dedup_check\"");
}

#[test]
fn serde_deserialize_roundtrip_select() {
    let op: DsqpOperation = serde_json::from_str("\"select\"").unwrap();
    assert_eq!(op, DsqpOperation::Select);
}

#[test]
fn serde_deserialize_alias_vector_search_backward_compat() {
    // 旧客户端可能发送 "vector_search"（snake_case）
    let op: DsqpOperation = serde_json::from_str("\"vector_search\"").unwrap();
    assert_eq!(op, DsqpOperation::VectorSearch);
}

#[test]
fn serde_deserialize_alias_text_search_backward_compat() {
    let op: DsqpOperation = serde_json::from_str("\"text_search\"").unwrap();
    assert_eq!(op, DsqpOperation::TextSearch);
}

#[test]
fn serde_deserialize_alias_hybrid_search_backward_compat() {
    let op: DsqpOperation = serde_json::from_str("\"hybrid_search\"").unwrap();
    assert_eq!(op, DsqpOperation::HybridSearch);
}

#[test]
fn serde_deserialize_alias_disk_ann_search_backward_compat() {
    let op: DsqpOperation = serde_json::from_str("\"disk_ann_search\"").unwrap();
    assert_eq!(op, DsqpOperation::DiskAnnSearch);
}

#[test]
fn serde_deserialize_canonical_and_alias_both_work() {
    // 规范形式（rename）
    let canonical: DsqpOperation = serde_json::from_str("\"vectorsearch\"").unwrap();
    assert_eq!(canonical, DsqpOperation::VectorSearch);

    // 旧形式（alias）
    let aliased: DsqpOperation = serde_json::from_str("\"vector_search\"").unwrap();
    assert_eq!(aliased, DsqpOperation::VectorSearch);
}

#[test]
fn serde_roundtrip_all_basic_operations() {
    let ops = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Upsert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Aggregate,
    ];
    for op in &ops {
        let json = serde_json::to_string(op).unwrap();
        let back: DsqpOperation = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, op, "serde 往返失败: {json}");
    }
}

#[test]
fn serde_deserialize_unknown_returns_error() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"nonexistent_op\"");
    assert!(result.is_err(), "未知操作应反序列化失败");
}

#[test]
fn serde_deserialize_empty_string_returns_error() {
    let result: Result<DsqpOperation, _> = serde_json::from_str("\"\"");
    assert!(result.is_err(), "空字符串应反序列化失败");
}

// =========================================================================
// Display ↔ serde serialize 一致性
// =========================================================================

#[test]
fn display_and_serde_serialize_are_identical() {
    let all = all_variants_list();
    for op in &all {
        let display = op.to_string();
        let serialized = serde_json::to_string(op).unwrap();
        // serialized 包含引号
        let expected = format!("\"{display}\"");
        assert_eq!(
            serialized, expected,
            "Display('{display}') 与 serde 序列化('{serialized}') 不一致"
        );
    }
}

// =========================================================================
// PartialEq
// =========================================================================

#[test]
fn eq_same_variants() {
    assert_eq!(DsqpOperation::Select, DsqpOperation::Select);
    assert_eq!(DsqpOperation::VectorSearch, DsqpOperation::VectorSearch);
}

#[test]
fn ne_different_variants() {
    assert_ne!(DsqpOperation::Select, DsqpOperation::Insert);
    assert_ne!(DsqpOperation::VectorSearch, DsqpOperation::TextSearch);
}

// =========================================================================
// 辅助：获取所有变体列表
// =========================================================================

fn all_variants_list() -> Vec<DsqpOperation> {
    use DsqpOperation::*;
    vec![
        Select,
        Insert,
        Upsert,
        Update,
        Delete,
        BulkInsert,
        BulkUpsert,
        Aggregate,
        VectorSearch,
        TextSearch,
        HybridSearch,
        Observe,
        Actuate,
        Subscribe,
        Remember,
        Recall,
        Forget,
        Saga,
        Pipeline,
        Call,
        Begin,
        Commit,
        Rollback,
        DedupCheck,
        DedupFind,
        GraphAddEdge,
        GraphQueryEdge,
        GraphQueryDegree,
        GraphTopNodes,
        AltIndexBuild,
        AltIndexLookup,
        AltIndexStats,
        CamalTune,
        CamalStatus,
        KgAddTriple,
        KgQuery,
        KgPathQuery,
        KgTransitiveClosure,
        KgForwardReason,
        KgStats,
        ColumnarCreate,
        ColumnarInsert,
        ColumnarScan,
        ColumnarAggregate,
        ColumnarFilter,
        AutoEmbedConfig,
        AutoEmbedStatus,
        AutoEmbed,
        GraphRagInsert,
        GraphRagSearch,
        GraphRagCommunities,
        GraphRagBatchSearch,
        DiskAnnSearch,
        Backup,
        Restore,
        VectorCompact,
        VectorRangeSearch,
        DedupVector,
        BatchVectorSearch,
        VectorMerge,
        VectorStats,
        CreateView,
        DropView,
        QueryView,
        DropTable,
        Metrics,
    ]
}

// =========================================================================
// proptest 不变量
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：all_operation_names 中每个名称都能通过 serde 反序列化还原为某个操作，
    /// 且还原后再序列化的结果与原始名称一致。
    #[test]
    fn prop_all_operation_names_serde_roundtrip(
        idx in 0usize..66,
    ) {
        let names = DsqpOperation::all_operation_names();
        prop_assume!(idx < names.len());
        let name = names[idx];
        let json_str = format!("\"{name}\"");
        let op: DsqpOperation = serde_json::from_str(&json_str).unwrap();
        let reserialized = serde_json::to_string(&op).unwrap();
        prop_assert_eq!(reserialized, json_str);
    }

    /// 不变量：Display 输出与 serde 序列化结果恒一致（对所有变体）。
    #[test]
    fn prop_display_equals_serde(
        idx in 0usize..66,
    ) {
        let all = all_variants_list();
        prop_assume!(idx < all.len());
        let op = &all[idx];
        let display = op.to_string();
        let serialized = serde_json::to_string(op).unwrap();
        prop_assert_eq!(serialized, format!("\"{display}\""));
    }
}
