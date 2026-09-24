/// DSQP operation enum and Display implementation
use serde::{Deserialize, Serialize};

// Macro to auto-generate operation names and Display implementation
// This eliminates manual synchronization between all_operation_names() and Display
macro_rules! declare_dsqp_operations {
    (
        $(
            $(#[$meta:meta])*
            $variant:ident $(| $enum_alias:ident)* $({$serde_rename:expr, $serde_alias:expr})* => $name:expr,
        )*
    ) => {
        #[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
        // A-82-1 修复：rename_all 从 "lowercase" 改为 "snake_case"，使多词变体
        // (DedupCheck/GraphAddEdge/...) 的 serde 序列化结果与 Display 实现一致。
        #[serde(rename_all = "snake_case")]
        pub enum DsqpOperation {
            $(
                $(#[$meta])*
                #[serde($(rename = $serde_rename, alias = $serde_alias),*)]
                $variant $(| $enum_alias)*,
            )*
        }

        impl DsqpOperation {
            /// MCP2 修复：返回所有操作变体的规范名称列表。
            ///
            /// 用于 MCP `resources/read` 与 `initialize` 自动派生操作清单，
            /// 现通过宏自动生成，与 enum 定义完全同步，无需手动维护。
            pub fn all_operation_names() -> Vec<&'static str> {
                vec![
                    $($name,)*
                ]
            }

            /// 服务端当前协议版本（spec §10.3.3，plan35）——与 `docs/dsqp.md`
            /// 规范文档版本对齐（v1.6：意图闸门/admin 双通道/载荷协商/版本协商
            /// 语义全部就位）。每升一版 +1，并保持对旧版本的"加不加删"兼容。
            pub const SUPPORTED_PROTOCOL_VERSION: &'static str = "1.6";

            /// 兼容接受的版本集合（含当前）。"加不加删"原则下 1.0 起的全部
            /// 1.x 声明语义仍成立（只增不删）；超出集合（更高版本/非 1.x/
            /// 非法格式）= 服务端无法保证语义解释 → `INVALID_REQUEST` 拒绝
            /// （fail-closed：静默按旧语义解释未知版本 = 静默错误结果）。
            pub const SUPPORTED_PROTOCOL_VERSIONS: &'static [&'static str] =
                &["1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6"];

            /// 版本协商校验（spec §10.3.3，plan35 落地）。
            ///
            /// - `None`：客户端未声明 → 按当前版本处理（响应不回显版本字段）
            /// - `Some(v)` 且 v ∈ SUPPORTED_PROTOCOL_VERSIONS → 放行（响应回显）
            /// - 其他 → Err（错误消息列出支持集，客户端可自愈）
            pub fn validate_protocol_version(declared: Option<&str>) -> Result<(), String> {
                match declared {
                    None => Ok(()),
                    Some(v) if Self::SUPPORTED_PROTOCOL_VERSIONS.contains(&v) => Ok(()),
                    Some(v) => Err(format!(
                        "unsupported protocol_version '{}': this server supports {:?} (current: {})",
                        v,
                        Self::SUPPORTED_PROTOCOL_VERSIONS,
                        Self::SUPPORTED_PROTOCOL_VERSION,
                    )),
                }
            }

            /// 判断操作是否需要表名参数。
            ///
            /// 基于代码审查建议（P1-3）：消除硬编码操作列表，
            /// 将"哪些操作需要表名字段"的判断逻辑集中到 enum 定义处。
            ///
            /// 不需要表名的操作类型：
            /// - 全局管理操作：Metrics（监控指标）、Backup/Restore（备份恢复）
            /// - 事务操作：Begin/Commit/Rollback（事务控制语句）
            /// - DDL操作：DropTable（仅依赖表名，无需table字段参数）
            /// - DSQP spec §2.6-2.9 非表操作：Remember/Recall/Forget（AI 记忆，作用域
            ///   而非表）、Observe/Subscribe（watch 订阅以 action+since 工作）、
            ///   GraphAddEdge/GraphQueryEdge/GraphQueryDegree/GraphTopNodes +
            ///   KgAddTriple/KgQuery/KgPathQuery（图节点是字符串 ID 非行）、
            ///   Actuate/Call（target/action 参数化动作）——这些操作在 spec wire 上
            ///   本就不带 table 字段，强制要求 = 协议面断链。
            pub fn requires_table(&self) -> bool {
                !matches!(
                    self,
            Self::Metrics
                | Self::Backup
                | Self::Restore
                | Self::Begin
                | Self::Commit
                | Self::Rollback
                | Self::DropTable
                | Self::Admin // 管理操作不依赖 table 字段（由 action 路由）
                | Self::Remember // DSQP spec §2.6-2.9 非表操作（见上方注释）
                | Self::Recall
                | Self::Forget
                | Self::Observe
                | Self::Subscribe
                | Self::GraphAddEdge
                | Self::GraphQueryEdge
                | Self::GraphQueryDegree
                | Self::GraphTopNodes
                | Self::KgAddTriple
                | Self::KgQuery
                | Self::KgPathQuery
                | Self::KgTransitiveClosure
                | Self::KgForwardReason
                | Self::KgStats
                | Self::Actuate
                | Self::Call
                )
            }
        }

        impl std::fmt::Display for DsqpOperation {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    $(Self::$variant $(| Self::$enum_alias)* => write!(f, $name),)*
                }
            }
        }
    };
}

// Auto-generated operation definitions with synchronized names
declare_dsqp_operations! {
    // Core CRUD operations
    Select => "select",
    Insert => "insert",
    Upsert => "upsert",
    Update => "update",
    Delete => "delete",

    // Bulk operations
    /// W8：批量插入独立操作名。
    ///
    /// 与 Insert（支持 data 数组）语义等价，但明确表达"批量"意图。
    /// 客户端可用此操作名触发批处理优化路径（单次 WAL fsync、批量索引构建）。
    /// 当前实现复用 execute_insert，未来可做单次 commit 优化。
    BulkInsert => "bulk_insert",
    /// W8：批量 upsert 独立操作名（同上语义）。
    BulkUpsert => "bulk_upsert",
    Aggregate => "aggregate",

    // Search operations (special renaming for backward compatibility)
    /// A-82-1: Display 输出 "vectorsearch"（无下划线），snake_case 会生成 "vector_search"，
    /// 用显式 rename 匹配 Display，alias 保持旧/新两种形式均可反序列化。
    VectorSearch {"vectorsearch", "vector_search"} => "vectorsearch",
    TextSearch {"textsearch", "text_search"} => "textsearch",
    HybridSearch {"hybridsearch", "hybrid_search"} => "hybridsearch",

    // Knowledge graph operations
    Observe => "observe",
    Actuate => "actuate",
    Subscribe => "subscribe",
    Remember => "remember",
    Recall => "recall",
    Forget => "forget",
    Saga => "saga",
    Pipeline => "pipeline",
    Call => "call",

    // Transaction operations
    Begin => "begin",
    Commit => "commit",
    Rollback => "rollback",

    // Deduplication operations
    DedupCheck => "dedup_check",
    DedupFind => "dedup_find",

    // Graph operations
    GraphAddEdge => "graph_add_edge",
    GraphQueryEdge => "graph_query_edge",
    GraphQueryDegree => "graph_query_degree",
    GraphTopNodes => "graph_top_nodes",
    // v3.9: GraphStore 原生图查询（KG-plan Phase 4/5）
    GraphMatch => "graph_match",
    GraphKhop => "graph_khop",
    GraphShortestPath => "graph_shortest_path",
    GraphPageRank => "graph_pagerank",

    // v1.3: ALT-Index + CAMAL
    AltIndexBuild => "alt_index_build",
    AltIndexLookup => "alt_index_lookup",
    AltIndexStats => "alt_index_stats",
    CamalTune => "camal_tune",
    CamalStatus => "camal_status",

    // v1.4: 知识图谱推理引擎 (Atom)
    KgAddTriple => "kg_add_triple",
    KgQuery => "kg_query",
    KgPathQuery => "kg_path_query",
    KgTransitiveClosure => "kg_transitive_closure",
    KgForwardReason => "kg_forward_reason",
    KgStats => "kg_stats",

    // v2.0: 列存引擎 (L3)
    ColumnarCreate => "columnar_create",
    ColumnarInsert => "columnar_insert",
    ColumnarScan => "columnar_scan",
    ColumnarAggregate => "columnar_aggregate",
    /// 十四期：DSQP 原生列式查询（谓词+多列 GROUP BY 聚合，直打 ChunkColumn，零 Arrow 边界）
    PaxQuery => "pax_query",
    ColumnarFilter => "columnar_filter",

    // v3.4/v3.5: Auto-Embedding + GraphRAG
    AutoEmbedConfig => "auto_embed_config",
    AutoEmbedStatus => "auto_embed_status",
    /// 执行文本→向量嵌入（auto_embed 模块三大职责之三：config/status 已接入，本变体接入执行路径）
    AutoEmbed => "auto_embed",
    GraphRagInsert => "graph_rag_insert",
    GraphRagSearch => "graph_rag_search",
    GraphRagCommunities => "graph_rag_communities",
    GraphRagBatchSearch => "graph_rag_batch_search",

    // DiskANN 磁盘向量搜索
    /// A-82-1: Display 输出 "diskann_search"，snake_case 会生成 "disk_ann_search"。
    DiskAnnSearch {"diskann_search", "disk_ann_search"} => "diskann_search",

    // v4.0: 备份/恢复
    Backup => "backup",
    Restore => "restore",

    // v4.1: 索引维护
    VectorCompact => "vector_compact",
    VectorRangeSearch => "vector_range_search",
    DedupVector => "dedup_vector",

    // v3.8: 论文优化操作
    BatchVectorSearch => "batch_vector_search",
    VectorMerge => "vector_merge",
    VectorStats => "vector_stats",
    CreateView => "create_view",
    DropView => "drop_view",
    QueryView => "query_view",

    /// 删除表（DROP TABLE）：清理 schema + 内存表 + namespace 注册
    DropTable => "drop_table",
    /// 查询基础监控指标（Plan 10 M3：返回 query_count/error_count/latency 快照）
    Metrics => "metrics",

    // v1.6：admin 双通道（DSQP 协议 + MCP 工具；两入口一实现）
    /// 管理动作路由（create_table/list_tables/get_stats/admin/get_intent_policy/
    /// set_intent_policy/add_intent_label/revoke_intent_label），`action` 字段必填。
    Admin => "admin",

    // v5.0: 空间索引（R-Tree）
    /// 空间窗口查询：MBR 与给定 bbox 相交的所有条目
    SpatialSearch => "spatial_search",
    /// 空间 KNN：离给定点最近的 k 个条目
    SpatialKnn => "spatial_knn",
    /// 构建 R-Tree 索引（显式二级索引）
    SpatialBuildIndex => "spatial_build_index",
    /// 持久化 R-Tree 索引到 .pksr 文件
    SpatialPersist => "spatial_persist",
}

// FromStr 反向映射（Plan34 S4 随 operation.rs 从 src/protocol/operation_helpers.rs 随迁——
// 孤儿规则：trait 与类型必须同 crate，原位 impl 随类型下沉）。
// PR1 修复：统一 parse 入口，消除 Display 和 parse_operation 两处重复维护。
impl std::str::FromStr for DsqpOperation {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_lowercase();
        let op = match lower.as_str() {
            // 基础 CRUD
            "select" => Self::Select,
            // DSQP spec §2.2：query 是面向 AI 的统一查询操作名（9 操作之一）。
            // 内部执行面拆为 Select/VectorSearch/...，此处 query ≡ Select 别名——
            // pipeline/memory 等内嵌步骤字符串走 FromStr 解析时不因 spec 名断链。
            "query" => Self::Select,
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
            "pax_query" => Self::PaxQuery,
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
            // v1.6 admin 双通道
            "admin" => Self::Admin,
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

#[cfg(test)]
mod operation_coverage_tests {
    use super::*;
    use crate::protocol_types::request::DsqpRequest;

    // =========================================================================
    // Stage 1: Coverage - Macro-generated code completeness
    // =========================================================================

    // ── plan35 版本协商（spec §10.3.3）──

    /// 当前版本常量与支持集末位一致（防止两处漂移）
    #[test]
    fn current_version_is_last_of_supported_set() {
        let last = DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS
            .last()
            .copied()
            .expect("支持集非空");
        assert_eq!(
            DsqpOperation::SUPPORTED_PROTOCOL_VERSION,
            last,
            "SUPPORTED_PROTOCOL_VERSION 必须是支持集的最新版本"
        );
    }

    /// None = 未声明 → 放行（按当前版本处理）
    #[test]
    fn undeclared_version_passes() {
        assert!(DsqpOperation::validate_protocol_version(None).is_ok());
    }

    /// 支持集内声明（1.0 初始版本 + 当前 1.6）→ 放行
    #[test]
    fn declared_supported_versions_pass() {
        for v in DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS {
            assert!(
                DsqpOperation::validate_protocol_version(Some(v)).is_ok(),
                "声明 {v} 应放行"
            );
        }
    }

    /// 更高版本/非法格式 → 拒绝且错误消息含支持集（客户端可自愈）
    #[test]
    fn declared_unsupported_versions_rejected_with_selfhealing_message() {
        for bad in ["9.9", "2.0", "1.7", "abc", ""] {
            let err = DsqpOperation::validate_protocol_version(Some(bad))
                .expect_err(&format!("声明 {bad:?} 应拒绝"));
            assert!(
                err.contains("1.6"),
                "错误消息应含当前版本供客户端自愈，实际：{err}"
            );
        }
    }

    /// supported_operations（宏派生）非空且覆盖 spec §2.0 速查表的 10 个
    /// 高层操作。速查表把 **MCP 路由面动作**与 **DSQP wire 原子操作**混列——
    /// plan35 对账钉死的分层映射（tools_route.rs 路由表 ↔ 宏清单）：
    /// `query`→Select 别名 / `transact`→saga+pipeline / `memory`→
    /// remember+recall+forget / `watch`→observe+subscribe / `graph`→
    /// graph_* 族；其余 5 个为直接 wire 名。
    #[test]
    fn all_operation_names_covers_spec_table() {
        let names = DsqpOperation::all_operation_names();
        assert!(!names.is_empty(), "宏派生操作清单非空");
        let require_all = |family: &[&str]| {
            for op in family {
                assert!(
                    names.contains(op),
                    "spec §2.0 操作族 `{family:?}` 的 wire 操作 `{op}` 不在宏派生清单中"
                );
            }
        };
        require_all(&["insert"]);
        require_all(&["update"]);
        require_all(&["delete"]);
        require_all(&["actuate"]);
        require_all(&["admin"]);
        // query ≡ Select（wire 别名）：FromStr 语义存在性
        assert!(
            "query".parse::<DsqpOperation>().is_ok(),
            "spec §2.0 操作 `query` 应可解析（Select 别名）"
        );
        require_all(&["saga", "pipeline"]); // transact 族
        require_all(&["remember", "recall", "forget"]); // memory 族
        require_all(&["observe", "subscribe"]); // watch 族
        require_all(&["graph_add_edge"]); // graph 族（代表性 wire 名）
    }

    /// wire 兼容：protocol_version 字段 skip_serializing_if —— 未声明时
    /// DsqpRequest 序列化不含该键（旧客户端/旧服务端互操作零破坏）
    #[test]
    fn undeclared_protocol_version_absent_from_wire() {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            ..Default::default()
        };
        let s = serde_json::to_string(&req).expect("序列化应成功");
        assert!(
            !s.contains("protocol_version"),
            "未声明版本时 wire 不得出现 protocol_version 键，实际：{s}"
        );
    }

    /// wire 往返：声明版本 → 序列化含该键 → 反序列化还原
    #[test]
    fn declared_protocol_version_roundtrips() {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            protocol_version: Some("1.0".into()),
            ..Default::default()
        };
        let s = serde_json::to_string(&req).expect("序列化应成功");
        assert!(s.contains("\"protocol_version\":\"1.0\""), "实际：{s}");
        let back: DsqpRequest = serde_json::from_str(&s).expect("反序列化应成功");
        assert_eq!(back.protocol_version.as_deref(), Some("1.0"));
    }

    #[test]
    fn all_operation_names_completeness() {
        let names = DsqpOperation::all_operation_names();
        // Verify all names are unique
        let unique_names: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(
            unique_names.len(),
            names.len(),
            "All operation names should be unique"
        );

        // Verify all names are lowercase snake_case or special formats
        for name in &names {
            assert!(!name.is_empty(), "Operation name should not be empty");
            assert!(
                name.len() <= 25,
                "Operation name should be reasonable length, got '{}' (len {})",
                name,
                name.len()
            );
        }
    }

    #[test]
    fn display_coverage_all_variants() {
        // Test every single operation variant to ensure Display branches are covered
        let operations = vec![
            // Core CRUD
            DsqpOperation::Select,
            DsqpOperation::Insert,
            DsqpOperation::Upsert,
            DsqpOperation::Update,
            DsqpOperation::Delete,
            // Bulk operations
            DsqpOperation::BulkInsert,
            DsqpOperation::BulkUpsert,
            DsqpOperation::Aggregate,
            // Search operations
            DsqpOperation::VectorSearch,
            DsqpOperation::TextSearch,
            DsqpOperation::HybridSearch,
            // Knowledge graph
            DsqpOperation::Observe,
            DsqpOperation::Actuate,
            DsqpOperation::Subscribe,
            DsqpOperation::Remember,
            DsqpOperation::Recall,
            DsqpOperation::Forget,
            DsqpOperation::Saga,
            DsqpOperation::Pipeline,
            DsqpOperation::Call,
            // Transactions
            DsqpOperation::Begin,
            DsqpOperation::Commit,
            DsqpOperation::Rollback,
            // Deduplication
            DsqpOperation::DedupCheck,
            DsqpOperation::DedupFind,
            // Graph operations
            DsqpOperation::GraphAddEdge,
            DsqpOperation::GraphQueryEdge,
            DsqpOperation::GraphQueryDegree,
            DsqpOperation::GraphTopNodes,
            DsqpOperation::GraphMatch,
            DsqpOperation::GraphKhop,
            DsqpOperation::GraphShortestPath,
            DsqpOperation::GraphPageRank,
            // ALT-Index + CAMAL
            DsqpOperation::AltIndexBuild,
            DsqpOperation::AltIndexLookup,
            DsqpOperation::AltIndexStats,
            DsqpOperation::CamalTune,
            DsqpOperation::CamalStatus,
            // Knowledge graph
            DsqpOperation::KgAddTriple,
            DsqpOperation::KgQuery,
            DsqpOperation::KgPathQuery,
            DsqpOperation::KgTransitiveClosure,
            DsqpOperation::KgForwardReason,
            DsqpOperation::KgStats,
            // Columnar
            DsqpOperation::ColumnarCreate,
            DsqpOperation::ColumnarInsert,
            DsqpOperation::ColumnarScan,
            DsqpOperation::ColumnarAggregate,
            DsqpOperation::ColumnarFilter,
            // Auto-Embed + GraphRAG
            DsqpOperation::AutoEmbedConfig,
            DsqpOperation::AutoEmbedStatus,
            DsqpOperation::AutoEmbed,
            DsqpOperation::GraphRagInsert,
            DsqpOperation::GraphRagSearch,
            DsqpOperation::GraphRagCommunities,
            DsqpOperation::GraphRagBatchSearch,
            // v5.0: Spatial (R-Tree)
            DsqpOperation::SpatialSearch,
            DsqpOperation::SpatialKnn,
            DsqpOperation::SpatialBuildIndex,
            DsqpOperation::SpatialPersist,
            // DiskANN
            DsqpOperation::DiskAnnSearch,
            // Backup/Restore
            DsqpOperation::Backup,
            DsqpOperation::Restore,
            // Index maintenance
            DsqpOperation::VectorCompact,
            DsqpOperation::VectorRangeSearch,
            DsqpOperation::DedupVector,
            // v3.8 operations
            DsqpOperation::BatchVectorSearch,
            DsqpOperation::VectorMerge,
            DsqpOperation::VectorStats,
            DsqpOperation::CreateView,
            DsqpOperation::DropView,
            DsqpOperation::QueryView,
            // DDL and monitoring
            DsqpOperation::DropTable,
            DsqpOperation::Metrics,
        ];

        // Verify Display works for all operations
        for op in operations {
            let display_str = op.to_string();
            assert!(
                !display_str.is_empty(),
                "Display should not return empty string for {:?}",
                op
            );
            assert!(
                display_str.len() <= 25,
                "Display output should be reasonable length"
            );
        }
    }

    #[test]
    fn display_vs_all_operation_names_consistency() {
        let names = DsqpOperation::all_operation_names();

        // Test that all operation names match Display output
        let operations = vec![
            DsqpOperation::Select,
            DsqpOperation::Insert,
            DsqpOperation::Upsert,
            DsqpOperation::Update,
            DsqpOperation::Delete,
            DsqpOperation::BulkInsert,
            DsqpOperation::BulkUpsert,
            DsqpOperation::Aggregate,
            DsqpOperation::VectorSearch,
            DsqpOperation::TextSearch,
            DsqpOperation::HybridSearch,
            DsqpOperation::Observe,
            DsqpOperation::Actuate,
            DsqpOperation::Subscribe,
            DsqpOperation::Remember,
            DsqpOperation::Recall,
            DsqpOperation::Forget,
            DsqpOperation::Saga,
            DsqpOperation::Pipeline,
            DsqpOperation::Call,
            DsqpOperation::Begin,
            DsqpOperation::Commit,
            DsqpOperation::Rollback,
            DsqpOperation::DedupCheck,
            DsqpOperation::DedupFind,
            DsqpOperation::GraphAddEdge,
            DsqpOperation::GraphQueryEdge,
            DsqpOperation::GraphQueryDegree,
            DsqpOperation::GraphTopNodes,
            DsqpOperation::GraphMatch,
            DsqpOperation::GraphKhop,
            DsqpOperation::GraphShortestPath,
            DsqpOperation::GraphPageRank,
            DsqpOperation::AltIndexBuild,
            DsqpOperation::AltIndexLookup,
            DsqpOperation::AltIndexStats,
            DsqpOperation::CamalTune,
            DsqpOperation::CamalStatus,
            DsqpOperation::KgAddTriple,
            DsqpOperation::KgQuery,
            DsqpOperation::KgPathQuery,
            DsqpOperation::KgTransitiveClosure,
            DsqpOperation::KgForwardReason,
            DsqpOperation::KgStats,
            DsqpOperation::ColumnarCreate,
            DsqpOperation::ColumnarInsert,
            DsqpOperation::ColumnarScan,
            DsqpOperation::ColumnarAggregate,
            DsqpOperation::ColumnarFilter,
            DsqpOperation::AutoEmbedConfig,
            DsqpOperation::AutoEmbedStatus,
            DsqpOperation::AutoEmbed,
            DsqpOperation::GraphRagInsert,
            DsqpOperation::GraphRagSearch,
            DsqpOperation::GraphRagCommunities,
            DsqpOperation::GraphRagBatchSearch,
            // v5.0: Spatial (R-Tree)
            DsqpOperation::SpatialSearch,
            DsqpOperation::SpatialKnn,
            DsqpOperation::SpatialBuildIndex,
            DsqpOperation::SpatialPersist,
            DsqpOperation::DiskAnnSearch,
            DsqpOperation::Backup,
            DsqpOperation::Restore,
            DsqpOperation::VectorCompact,
            DsqpOperation::VectorRangeSearch,
            DsqpOperation::DedupVector,
            DsqpOperation::BatchVectorSearch,
            DsqpOperation::VectorMerge,
            DsqpOperation::VectorStats,
            DsqpOperation::CreateView,
            DsqpOperation::DropView,
            DsqpOperation::QueryView,
            DsqpOperation::DropTable,
            DsqpOperation::Metrics,
        ];

        for op in operations {
            let display_str = op.to_string();
            let display_str_ref: &str = display_str.as_ref();
            assert!(
                names.contains(&display_str_ref),
                "Display output '{}' not found in all_operation_names() for {:?}",
                display_str,
                op
            );
        }
    }

    #[test]
    fn requires_table_all_operations() {
        // Test requires_table() for all operations to ensure branch coverage
        let requires_table = vec![
            (DsqpOperation::Select, true),
            (DsqpOperation::Insert, true),
            (DsqpOperation::Upsert, true),
            (DsqpOperation::Update, true),
            (DsqpOperation::Delete, true),
            (DsqpOperation::BulkInsert, true),
            (DsqpOperation::BulkUpsert, true),
            (DsqpOperation::Aggregate, true),
            (DsqpOperation::VectorSearch, true),
            (DsqpOperation::TextSearch, true),
            (DsqpOperation::HybridSearch, true),
            (DsqpOperation::Saga, true),
            (DsqpOperation::Pipeline, true),
        ];

        let no_table_required = vec![
            (DsqpOperation::Begin, false),
            (DsqpOperation::Commit, false),
            (DsqpOperation::Rollback, false),
            (DsqpOperation::Backup, false),
            (DsqpOperation::Restore, false),
            (DsqpOperation::Metrics, false),
            (DsqpOperation::DropTable, false),
            (DsqpOperation::Admin, false),
            // plan35 修正（2026-09-06）：以下各操作挪入本组——实现侧排除名单
            // 与 §注释（spec wire 上本就不带 table 字段：watch 订阅以
            // action+since 工作、memory 作用域、graph 节点是字符串 ID、
            // actuate/call 为 target/action 参数化动作）自诞生即如此，本测试
            // 此前误放 requires_table 组（pre-existing 红，实现有设计注释
            // 背书，断言错）。
            (DsqpOperation::Remember, false),
            (DsqpOperation::Recall, false),
            (DsqpOperation::Forget, false),
            (DsqpOperation::Observe, false),
            (DsqpOperation::Subscribe, false),
            (DsqpOperation::GraphAddEdge, false),
            (DsqpOperation::GraphQueryEdge, false),
            (DsqpOperation::GraphQueryDegree, false),
            (DsqpOperation::GraphTopNodes, false),
            (DsqpOperation::KgAddTriple, false),
            (DsqpOperation::KgQuery, false),
            (DsqpOperation::KgPathQuery, false),
            (DsqpOperation::KgTransitiveClosure, false),
            (DsqpOperation::KgForwardReason, false),
            (DsqpOperation::KgStats, false),
            (DsqpOperation::Actuate, false),
            (DsqpOperation::Call, false),
        ];

        for (op, expected) in requires_table {
            assert_eq!(
                op.requires_table(),
                expected,
                "requires_table() failed for {:?}",
                op
            );
        }

        for (op, expected) in no_table_required {
            assert_eq!(
                op.requires_table(),
                expected,
                "requires_table() failed for {:?}",
                op
            );
        }
    }

    #[test]
    fn serde_special_rename_coverage() {
        // Test serde special rename coverage for VectorSearch, TextSearch, HybridSearch, DiskAnnSearch
        let operations_with_special_rename = vec![
            DsqpOperation::VectorSearch,
            DsqpOperation::TextSearch,
            DsqpOperation::HybridSearch,
            DsqpOperation::DiskAnnSearch,
        ];

        for op in operations_with_special_rename {
            // Verify serialization works
            let serialized = serde_json::to_string(&op).unwrap();
            assert!(!serialized.is_empty(), "Serialization failed for {:?}", op);

            // Verify deserialization works with both forms
            let display_name = op.to_string();
            let deserialized_from_display: DsqpOperation =
                serde_json::from_str(&format!("\"{}\"", display_name)).unwrap();
            assert_eq!(
                deserialized_from_display, op,
                "Deserialization from display name failed for {:?}",
                op
            );
        }
    }

    #[test]
    fn serde_alias_coverage() {
        // Test serde alias coverage for backward compatibility
        let alias_tests = vec![
            ("vectorsearch", DsqpOperation::VectorSearch),
            ("vector_search", DsqpOperation::VectorSearch),
            ("textsearch", DsqpOperation::TextSearch),
            ("text_search", DsqpOperation::TextSearch),
            ("hybridsearch", DsqpOperation::HybridSearch),
            ("hybrid_search", DsqpOperation::HybridSearch),
            ("diskann_search", DsqpOperation::DiskAnnSearch),
            ("disk_ann_search", DsqpOperation::DiskAnnSearch),
        ];

        for (alias_str, expected_op) in alias_tests {
            let deserialized: DsqpOperation =
                serde_json::from_str(&format!("\"{}\"", alias_str)).unwrap();
            assert_eq!(
                deserialized, expected_op,
                "Alias '{}' should deserialize to {:?}",
                alias_str, expected_op
            );
        }
    }

    #[test]
    fn display_format_consistency() {
        // Test that Display output follows expected formatting rules
        let special_formats = vec![
            (DsqpOperation::VectorSearch, "vectorsearch"), // No underscore
            (DsqpOperation::TextSearch, "textsearch"),     // No underscore
            (DsqpOperation::HybridSearch, "hybridsearch"), // No underscore
            (DsqpOperation::DiskAnnSearch, "diskann_search"), // Special case
        ];

        for (op, expected) in special_formats {
            assert_eq!(
                op.to_string(),
                expected,
                "Display format inconsistent for {:?}",
                op
            );
        }

        // Verify snake_case format for most operations
        let snake_case_ops = vec![
            DsqpOperation::BulkInsert,
            DsqpOperation::BulkUpsert,
            DsqpOperation::DedupCheck,
            DsqpOperation::DedupFind,
            DsqpOperation::GraphAddEdge,
            DsqpOperation::GraphQueryEdge,
            DsqpOperation::GraphQueryDegree,
            DsqpOperation::GraphTopNodes,
            DsqpOperation::GraphMatch,
            DsqpOperation::GraphKhop,
            DsqpOperation::GraphShortestPath,
            DsqpOperation::GraphPageRank,
            DsqpOperation::AltIndexBuild,
            DsqpOperation::AltIndexLookup,
            DsqpOperation::AltIndexStats,
            DsqpOperation::CamalTune,
            DsqpOperation::CamalStatus,
            // v5.0: Spatial (R-Tree)
            DsqpOperation::SpatialSearch,
            DsqpOperation::SpatialKnn,
            DsqpOperation::SpatialBuildIndex,
            DsqpOperation::SpatialPersist,
        ];

        for op in snake_case_ops {
            let display = op.to_string();
            assert!(
                display.contains('_')
                    || display
                        .chars()
                        .all(|c| c.is_lowercase() || c.is_ascii_digit()),
                "Display output should be snake_case: got '{}' for {:?}",
                display,
                op
            );
        }
    }

    // =========================================================================
    // Stage 2: Proptest invariants (铁律 29)
    // =========================================================================

    #[test]
    fn display_roundtrip_invariant() {
        // Test invariant: Display -> String -> Display should be consistent
        let operations = vec![
            DsqpOperation::Select,
            DsqpOperation::Insert,
            DsqpOperation::VectorSearch,
            DsqpOperation::Backup,
            DsqpOperation::Metrics,
        ];

        for op in operations {
            let display_str = op.to_string();
            assert!(!display_str.is_empty());

            // Verify the Display output is in all_operation_names
            let names = DsqpOperation::all_operation_names();
            assert!(names.contains(&display_str.as_str()));
        }
    }

    #[test]
    fn serde_roundtrip_invariant() {
        // Test invariant: Serialize -> Deserialize should preserve equality
        let operations = vec![
            DsqpOperation::Select,
            DsqpOperation::Insert,
            DsqpOperation::VectorSearch,
            DsqpOperation::Backup,
            DsqpOperation::Metrics,
        ];

        for op in operations {
            let serialized = serde_json::to_string(&op).unwrap();
            let deserialized: DsqpOperation = serde_json::from_str(&serialized).unwrap();
            assert_eq!(
                op, deserialized,
                "Roundtrip serialization failed for {:?}",
                op
            );
        }
    }

    #[test]
    fn clone_equality_invariant() {
        // Test invariant: Clone should produce equal operations
        let operations = vec![
            DsqpOperation::Select,
            DsqpOperation::Insert,
            DsqpOperation::VectorSearch,
        ];

        for op in operations {
            let cloned = op.clone();
            assert_eq!(op, cloned, "Clone should preserve equality");
        }
    }
}
