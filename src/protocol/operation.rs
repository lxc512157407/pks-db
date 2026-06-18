/// DSQP operation enum and Display implementation
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DsqpOperation {
    Select,
    Insert,
    Upsert,
    Update,
    Delete,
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
    // v1.3: ALT-Index + CAMAL
    AltIndexBuild,
    AltIndexLookup,
    AltIndexStats,
    CamalTune,
    CamalStatus,
    // v1.4: 知识图谱推理引擎 (Atom)
    KgAddTriple,
    KgQuery,
    KgPathQuery,
    KgTransitiveClosure,
    KgForwardReason,
    KgStats,
    // v2.0: 列存引擎 (L3)
    ColumnarCreate,
    ColumnarInsert,
    ColumnarScan,
    ColumnarAggregate,
    ColumnarFilter,
    // v3.4/v3.5: Auto-Embedding + GraphRAG
    AutoEmbedConfig,
    AutoEmbedStatus,
    GraphRagInsert,
    GraphRagSearch,
    GraphRagCommunities,
    GraphRagBatchSearch,
    // DiskANN 磁盘向量搜索
    DiskAnnSearch,
    // v4.0: 备份/恢复
    Backup,
    Restore,
    // v4.1: 索引维护
    VectorCompact,
    VectorRangeSearch,
    DedupVector,
    // v3.8: 论文优化操作
    BatchVectorSearch,
    VectorMerge,
    VectorStats,
    CreateView,
    DropView,
    QueryView,
}

impl std::fmt::Display for DsqpOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Select => write!(f, "select"),
            Self::Insert => write!(f, "insert"),
            Self::Upsert => write!(f, "upsert"),
            Self::Update => write!(f, "update"),
            Self::Delete => write!(f, "delete"),
            Self::Aggregate => write!(f, "aggregate"),
            Self::VectorSearch => write!(f, "vectorsearch"),
            Self::TextSearch => write!(f, "textsearch"),
            Self::HybridSearch => write!(f, "hybridsearch"),
            Self::Observe => write!(f, "observe"),
            Self::Actuate => write!(f, "actuate"),
            Self::Subscribe => write!(f, "subscribe"),
            Self::Remember => write!(f, "remember"),
            Self::Recall => write!(f, "recall"),
            Self::Forget => write!(f, "forget"),
            Self::Saga => write!(f, "saga"),
            Self::Pipeline => write!(f, "pipeline"),
            Self::Call => write!(f, "call"),
            Self::Begin => write!(f, "begin"),
            Self::Commit => write!(f, "commit"),
            Self::Rollback => write!(f, "rollback"),
            Self::DedupCheck => write!(f, "dedup_check"),
            Self::DedupFind => write!(f, "dedup_find"),
            Self::GraphAddEdge => write!(f, "graph_add_edge"),
            Self::GraphQueryEdge => write!(f, "graph_query_edge"),
            Self::GraphQueryDegree => write!(f, "graph_query_degree"),
            Self::GraphTopNodes => write!(f, "graph_top_nodes"),
            Self::AltIndexBuild => write!(f, "alt_index_build"),
            Self::AltIndexLookup => write!(f, "alt_index_lookup"),
            Self::AltIndexStats => write!(f, "alt_index_stats"),
            Self::CamalTune => write!(f, "camal_tune"),
            Self::CamalStatus => write!(f, "camal_status"),
            Self::KgAddTriple => write!(f, "kg_add_triple"),
            Self::KgQuery => write!(f, "kg_query"),
            Self::KgPathQuery => write!(f, "kg_path_query"),
            Self::KgTransitiveClosure => write!(f, "kg_transitive_closure"),
            Self::KgForwardReason => write!(f, "kg_forward_reason"),
            Self::KgStats => write!(f, "kg_stats"),
            Self::ColumnarCreate => write!(f, "columnar_create"),
            Self::ColumnarInsert => write!(f, "columnar_insert"),
            Self::ColumnarScan => write!(f, "columnar_scan"),
            Self::ColumnarAggregate => write!(f, "columnar_aggregate"),
            Self::ColumnarFilter => write!(f, "columnar_filter"),
            Self::AutoEmbedConfig => write!(f, "auto_embed_config"),
            Self::AutoEmbedStatus => write!(f, "auto_embed_status"),
            Self::GraphRagInsert => write!(f, "graph_rag_insert"),
            Self::GraphRagSearch => write!(f, "graph_rag_search"),
            Self::GraphRagCommunities => write!(f, "graph_rag_communities"),
            Self::GraphRagBatchSearch => write!(f, "graph_rag_batch_search"),
            Self::DiskAnnSearch => write!(f, "diskann_search"),
            Self::Backup => write!(f, "backup"),
            Self::Restore => write!(f, "restore"),
            Self::VectorCompact => write!(f, "vector_compact"),
            Self::VectorRangeSearch => write!(f, "vector_range_search"),
            Self::DedupVector => write!(f, "dedup_vector"),
            Self::BatchVectorSearch => write!(f, "batch_vector_search"),
            Self::VectorMerge => write!(f, "vector_merge"),
            Self::VectorStats => write!(f, "vector_stats"),
            Self::CreateView => write!(f, "create_view"),
            Self::DropView => write!(f, "drop_view"),
            Self::QueryView => write!(f, "query_view"),
        }
    }
}

/// PR1 修复：统一 parse 入口，消除 Display 和 parse_operation 两处重复维护。
///
/// saga_ops::parse_operation 之前独立维护一份 match 表，新增操作需同时改两处。
/// 现在由 FromStr 提供唯一的反向映射，parse_operation 直接调用本实现。
impl FromStr for DsqpOperation {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_lowercase();
        let op = match lower.as_str() {
            // 基础 CRUD
            "select" => Self::Select,
            "insert" => Self::Insert,
            "upsert" => Self::Upsert,
            "update" => Self::Update,
            "delete" => Self::Delete,
            "aggregate" => Self::Aggregate,
            // 向量/文本/混合搜索（含 snake_case 别名）
            "vectorsearch" | "vector_search" => Self::VectorSearch,
            "textsearch" | "text_search" => Self::TextSearch,
            "hybridsearch" | "hybrid_search" => Self::HybridSearch,
            // Agent Memory
            "observe" => Self::Observe,
            "actuate" => Self::Actuate,
            "subscribe" => Self::Subscribe,
            "remember" => Self::Remember,
            "recall" => Self::Recall,
            "forget" => Self::Forget,
            // 事务 & 工作流
            "saga" => Self::Saga,
            "pipeline" => Self::Pipeline,
            "call" => Self::Call,
            "begin" => Self::Begin,
            "commit" => Self::Commit,
            "rollback" => Self::Rollback,
            // 去重
            "dedup_check" => Self::DedupCheck,
            "dedup_find" => Self::DedupFind,
            // 图操作
            "graph_add_edge" => Self::GraphAddEdge,
            "graph_query_edge" => Self::GraphQueryEdge,
            "graph_query_degree" => Self::GraphQueryDegree,
            "graph_top_nodes" => Self::GraphTopNodes,
            // ALT-Index + CAMAL
            "alt_index_build" => Self::AltIndexBuild,
            "alt_index_lookup" => Self::AltIndexLookup,
            "alt_index_stats" => Self::AltIndexStats,
            "camal_tune" => Self::CamalTune,
            "camal_status" => Self::CamalStatus,
            // 知识图谱
            "kg_add_triple" => Self::KgAddTriple,
            "kg_query" => Self::KgQuery,
            "kg_path_query" => Self::KgPathQuery,
            "kg_transitive_closure" => Self::KgTransitiveClosure,
            "kg_forward_reason" => Self::KgForwardReason,
            "kg_stats" => Self::KgStats,
            // 列存引擎
            "columnar_create" => Self::ColumnarCreate,
            "columnar_insert" => Self::ColumnarInsert,
            "columnar_scan" => Self::ColumnarScan,
            "columnar_aggregate" => Self::ColumnarAggregate,
            "columnar_filter" => Self::ColumnarFilter,
            // Auto-Embed + GraphRAG
            "auto_embed_config" => Self::AutoEmbedConfig,
            "auto_embed_status" => Self::AutoEmbedStatus,
            "graph_rag_insert" => Self::GraphRagInsert,
            "graph_rag_search" => Self::GraphRagSearch,
            "graph_rag_communities" => Self::GraphRagCommunities,
            "graph_rag_batch_search" => Self::GraphRagBatchSearch,
            // DiskANN
            "diskann_search" => Self::DiskAnnSearch,
            // 备份/恢复
            "backup" => Self::Backup,
            "restore" => Self::Restore,
            // 索引维护
            "vector_compact" => Self::VectorCompact,
            "vector_range_search" => Self::VectorRangeSearch,
            "dedup_vector" => Self::DedupVector,
            // v3.8 论文优化
            "batch_vector_search" => Self::BatchVectorSearch,
            "vector_merge" => Self::VectorMerge,
            "vector_stats" => Self::VectorStats,
            "create_view" => Self::CreateView,
            "drop_view" => Self::DropView,
            "query_view" => Self::QueryView,
            _ => return Err(format!("未知操作 '{}'（可能是拼写错误）", s)),
        };
        Ok(op)
    }
}
