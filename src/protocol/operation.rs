/// DSQP operation enum and Display implementation
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
// A-82-1 修复：rename_all 从 "lowercase" 改为 "snake_case"，使多词变体
// (DedupCheck/GraphAddEdge/...) 的 serde 序列化结果与 Display 实现一致。
// 对单词变体 (Select/Insert/...) snake_case 等价于 lowercase，无影响。
// 对 Display 中未按下划线拆分的变体 (VectorSearch/DiskAnnSearch 等)，
// 用下方显式 #[serde(rename=..., alias=...)] 保持与 Display 一致并兼容旧客户端。
#[serde(rename_all = "snake_case")]
pub enum DsqpOperation {
    Select,
    Insert,
    Upsert,
    Update,
    Delete,
    /// W8：批量插入独立操作名。
    ///
    /// 与 Insert（支持 data 数组）语义等价，但明确表达"批量"意图。
    /// 客户端可用此操作名触发批处理优化路径（单次 WAL fsync、批量索引构建）。
    /// 当前实现复用 execute_insert，未来可做单次 commit 优化。
    BulkInsert,
    /// W8：批量 upsert 独立操作名（同上语义）。
    BulkUpsert,
    Aggregate,
    // A-82-1: Display 输出 "vectorsearch"（无下划线），snake_case 会生成 "vector_search"，
    // 用显式 rename 匹配 Display，alias 保持旧/新两种形式均可反序列化。
    #[serde(rename = "vectorsearch", alias = "vector_search")]
    VectorSearch,
    #[serde(rename = "textsearch", alias = "text_search")]
    TextSearch,
    #[serde(rename = "hybridsearch", alias = "hybrid_search")]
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
    /// 执行文本→向量嵌入（auto_embed 模块三大职责之三：config/status 已接入，本变体接入执行路径）
    AutoEmbed,
    GraphRagInsert,
    GraphRagSearch,
    GraphRagCommunities,
    GraphRagBatchSearch,
    // DiskANN 磁盘向量搜索
    // A-82-1: Display 输出 "diskann_search"，snake_case 会生成 "disk_ann_search"。
    #[serde(rename = "diskann_search", alias = "disk_ann_search")]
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
    /// 删除表（DROP TABLE）：清理 schema + 内存表 + namespace 注册
    DropTable,
    /// 查询基础监控指标（Plan 10 M3：返回 query_count/error_count/latency 快照）
    Metrics,
}

impl DsqpOperation {
    /// MCP2 修复：返回所有操作变体的规范名称列表。
    ///
    /// 用于 MCP `resources/read` 与 `initialize` 自动派生操作清单，
    /// 避免硬编码列表与 enum 不同步。
    pub fn all_operation_names() -> Vec<&'static str> {
        // 注意：必须与下面 Display 实现的字符串严格一一对应。
        // 新增 DsqpOperation 变体时只需在此处与 Display 同步添加一行。
        [
            "select",
            "insert",
            "upsert",
            "update",
            "delete",
            "bulk_insert",
            "bulk_upsert",
            "aggregate",
            "vectorsearch",
            "textsearch",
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
            "kg_stats",
            "columnar_create",
            "columnar_insert",
            "columnar_scan",
            "columnar_aggregate",
            "columnar_filter",
            "auto_embed_config",
            "auto_embed_status",
            "auto_embed",
            "graph_rag_insert",
            "graph_rag_search",
            "graph_rag_communities",
            "graph_rag_batch_search",
            "diskann_search",
            "backup",
            "restore",
            "vector_compact",
            "vector_range_search",
            "dedup_vector",
            "batch_vector_search",
            "vector_merge",
            "vector_stats",
            "create_view",
            "drop_view",
            "query_view",
            "drop_table",
            "metrics",
        ]
        .to_vec()
    }
}

impl std::fmt::Display for DsqpOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Select => write!(f, "select"),
            Self::Insert => write!(f, "insert"),
            Self::Upsert => write!(f, "upsert"),
            Self::BulkInsert => write!(f, "bulk_insert"),
            Self::BulkUpsert => write!(f, "bulk_upsert"),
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
            Self::AutoEmbed => write!(f, "auto_embed"),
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
            Self::DropTable => write!(f, "drop_table"),
            Self::Metrics => write!(f, "metrics"),
        }
    }
}
