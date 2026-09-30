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
            /// 全部操作变体（宏单源生成，与 enum 定义零漂移）。
            ///
            /// 供闸门分类守卫测试使用（pks-executor dispatch：每个操作必须
            /// 显式归入 写闸门 / 读闸门 / 豁免名单 之一——新增变体漏分类 =
            /// 静默游离于钩子体系外，P1-H1 教训）。
            pub const ALL: &'static [DsqpOperation] = &[$(Self::$variant),*];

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
                | Self::Savepoint
                | Self::RollbackToSavepoint
                | Self::ReleaseSavepoint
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
    // B-8 SQL 兼容性缺口补齐：子事务保存点（SUBTRANSACTION SAVEPOINT）。
    // 三个变体对应 PG/MySQL 的 SAVEPOINT name / ROLLBACK TO [SAVEPOINT] name /
    // RELEASE [SAVEPOINT] name。仅操作内存工作集快照（不碰存储层事务，外层
    // BEGIN/COMMIT/ROLLBACK 仍掌全局），使单事务内可细粒度回滚到任意检查点。
    Savepoint => "savepoint",
    RollbackToSavepoint => "rollback_to_savepoint",
    ReleaseSavepoint => "release_savepoint",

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

// ===== 模块拆分（2026-09-26，自原 964 行单文件按层拆出）=====
// 宏生成 enum + Display + all_operation_names（本文件保留 mod.rs 位置）
// FromStr 反向映射 impl
mod from_str;

#[cfg(test)]
mod operation_coverage_tests;
