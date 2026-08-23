//! DsqpOperation FromStr 实现
//!
//! 从 operation.rs 拆分，提供字符串到 DsqpOperation 的反向映射。
//! PR1 修复：统一 parse 入口，消除 Display 和 parse_operation 两处重复维护。

use super::operation::DsqpOperation;
use std::str::FromStr;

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
            "bulk_insert" => Self::BulkInsert,
            "bulk_upsert" => Self::BulkUpsert,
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
            "auto_embed" => Self::AutoEmbed,
            "graph_rag_insert" => Self::GraphRagInsert,
            "graph_rag_search" => Self::GraphRagSearch,
            "graph_rag_communities" => Self::GraphRagCommunities,
            "graph_rag_batch_search" => Self::GraphRagBatchSearch,
            // DiskANN
            "diskann_search" | "disk_ann_search" => Self::DiskAnnSearch,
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
            "drop_table" => Self::DropTable,
            "metrics" => Self::Metrics,
            // v3.9 GraphStore 原生图查询 + v5.0 空间索引（R-Tree）：
            // 枚举经 declare_dsqp_operations! 新增后 from_str 漏补这 8 臂，
            // 导致 all_operation_names 报告的操作名 FromStr 拒收（MCP 清单与实际解析不一致）。
            "graph_match" => Self::GraphMatch,
            "graph_khop" => Self::GraphKhop,
            "graph_shortest_path" => Self::GraphShortestPath,
            "graph_pagerank" => Self::GraphPageRank,
            "spatial_search" => Self::SpatialSearch,
            "spatial_knn" => Self::SpatialKnn,
            "spatial_build_index" => Self::SpatialBuildIndex,
            "spatial_persist" => Self::SpatialPersist,
            _ => return Err(format!("unknown operation '{}' (possible typo)", s)),
        };
        Ok(op)
    }
}
