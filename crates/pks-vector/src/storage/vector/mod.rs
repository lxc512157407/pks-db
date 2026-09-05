// distance 模块始终编译：config/subconfigs.rs 的 DistanceMetric + env_override 的 parse 依赖它。
// distance 模块纯计算（无外部依赖），~100 行，始终编译不影响包大小。
#[doc(hidden)]
pub mod distance;
#[doc(hidden)]
pub mod distance_neon;

// 以下全部子模块仅在 vector-search feature 下编译
#[cfg(feature = "vector-search")]
mod crack_ivf;
/// 向量检索引擎 — PKS-DB 最核心的检索模块
///
/// 集成 20+ 篇顶会论文（SIGMOD/VLDB/ICML/NeurIPS 2025-2026）的实现：
///
/// ## 索引架构
/// - **HNSW** — 分层可导航小世界图，内存向量索引主力
/// - **IVF²** — 倒排文件索引 v2（ICML 2025），自适应分区
/// - **CrackIVF** — 裂变 IVF（VLDB 2025），查询驱动自适应
/// - **IVF-PQ** — 乘积量化 IVF，内存压缩 32:1
/// - **DiskANN** — 磁盘向量索引（Vamana 图 + PQ），十亿级
///
/// ## 智能子系统
/// - **LiTune** — 强化学习参数自动调优
/// - **GPTuner** — GPU 辅助索引参数优化
/// - **SelfLearning** — 自学习查询计划（ES 演化策略 + Workload 分析）
/// - **SVFusion** — CPU-GPU 协同计算引擎
/// - **TransQL** — 自然语言查询意图推理
/// - **SemanticCache** — 语义缓存（RL-RAG 驱动）
/// - **EngineRouter** — 多引擎自适应路由（HNSW/IVF/DiskANN）
/// - **HybridOptimizer** — 混合检索优化器
///
/// ## 量化/压缩
/// - **SQ** — 标量量化
/// - **TurboQuant** — 自适应压缩量化
/// - **IDCompression** — 向量 ID 无损压缩（ANS + BitPacking）
/// - **PDXLayout** — 数据布局优化（Pruning）
///
/// ## 图增强 RAG
/// - **GraphGNN** — 图神经网络 RAG（DiGRA + 可微检索）
/// - **EnsembleBloom** — 集成布隆过滤器
/// - **Watermark** — 向量水印保护
///
/// ## 自适应
/// - **QuakeAdaptive** — 自适应分区选择
/// - **VectorStream** — 流式向量处理
#[cfg(feature = "vector-search")]
mod engine_router;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod ensemble_bloom;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod gptuner;
#[cfg(feature = "vector-search")]
mod gptuner_helpers;
#[cfg(feature = "vector-search")]
pub mod graph_gnn_rag;
#[cfg(feature = "vector-search")]
mod graph_vector;
#[cfg(feature = "vector-search")]
mod hnsw;
#[cfg(feature = "vector-search")]
mod hnsw_ops;
#[cfg(feature = "vector-search")]
pub mod hybrid_optimizer;
#[cfg(feature = "vector-search")]
pub mod id_compression;
#[cfg(feature = "vector-search")]
pub(crate) mod ivf2;
#[cfg(feature = "vector-search")]
mod ivf2_helpers;
#[cfg(feature = "vector-search")]
pub(crate) mod ivf_pq;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod litune;
pub mod learning_params;
#[cfg(feature = "vector-search")]
pub mod meta_codec;
#[cfg(feature = "vector-search")]
pub mod pdx_layout;
#[cfg(feature = "vector-search")]
mod persist;
#[cfg(feature = "vector-search")]
pub mod quake_adaptive;
#[cfg(feature = "vector-search")]
pub(crate) mod rbac;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod self_learning;
#[cfg(feature = "vector-search")]
pub(crate) mod semantic_cache;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod sq;
#[cfg(feature = "vector-search")]
mod store;
#[cfg(feature = "vector-search")]
pub(crate) mod svfusion;
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub mod transql;
#[cfg(feature = "vector-search")]
pub mod turbo_quant;
#[cfg(feature = "vector-search")]
pub(crate) mod vector_stream;
#[cfg(feature = "vector-search")]
mod vector_stream_helpers;
#[cfg(feature = "vector-search")]
pub(crate) mod watermark;
#[cfg(feature = "vector-search")]
mod watermark_helpers;

#[cfg(feature = "vector-search")]
pub use crack_ivf::{CrackIvfConfig, CrackIvfIndex};
// distance 始终编译（不受 vector-search feature 控制）
pub use distance::{DistanceMetric, distance, normalize};
pub use distance_neon::distance_neon;
#[cfg(feature = "vector-search")]
pub use engine_router::{EngineType, RouterConfig, VectorEngineRouter};
#[cfg(feature = "vector-search")]
pub use gptuner::{DatasetProfile, GPTuner, GPTunerConfig, GPTunerStats, TuningRecommendation};
#[cfg(feature = "vector-search")]
pub use graph_vector::{GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery, HybridResult};
#[cfg(feature = "vector-search")]
#[doc(hidden)]
pub use hnsw::{FastHnswStats, RevisitingPgStats};
#[cfg(feature = "vector-search")]
pub use hnsw::{HnswConfig, HnswIndex, SearchBudget, VectorId};
#[cfg(feature = "vector-search")]
pub use hnsw::{EF_SEARCH_RUNTIME, effective_ef_search};
#[cfg(feature = "vector-search")]
pub use ivf_pq::{IvfPqConfig, IvfPqIndex};
#[cfg(feature = "vector-search")]
pub use ivf2::{AttrFilter, AttrValue, Ivf2Config, Ivf2Index};
#[cfg(feature = "vector-search")]
pub use litune::{
    DotKnobSelector, LiTuneConfig, LiTuneOptimizer, LiTuneStats, QueryObservation, TunableParam,
};
#[cfg(feature = "vector-search")]
pub use persist::{load_store, save_store};
#[cfg(feature = "vector-search")]
pub use rbac::{Permission, Role, User, VectorRbac};
#[cfg(feature = "vector-search")]
pub use semantic_cache::{
    MAX_ENTRIES_RUNTIME, SemanticCacheConfig, SemanticCacheOptimizer, SemanticCacheStats,
    SmartCacheManager, VCacheThresholdManager, effective_max_entries,
};
#[cfg(feature = "vector-search")]
pub use sq::{SqCodec, SqConfig};
#[cfg(feature = "vector-search")]
pub use store::{SearchResult, VectorStore, meta_lookup};
#[cfg(feature = "vector-search")]
pub use svfusion::{SVFusionConfig, SVFusionEngine, SVFusionStats};
#[cfg(feature = "vector-search")]
pub use transql::{
    QueryFeatures, QueryIntent, RerankFeatures, SearchIntentParams, TransqlConfig, TransqlEngine,
    TransqlStats,
};
#[cfg(feature = "vector-search")]
pub use vector_stream::{
    StreamEvent, StreamOperator, StreamResult, VectorStreamConfig, VectorStreamEngine,
};
#[cfg(feature = "vector-search")]
pub use watermark::{VectorWatermark, WatermarkConfig, WatermarkVerifyResult};

#[cfg(all(test, feature = "vector-search"))]
mod tests;

#[cfg(all(test, feature = "vector-search"))]
mod bitpack_boundary_tests;

#[cfg(all(test, feature = "vector-search"))]
mod diskann_boundary_tests;

#[cfg(all(test, feature = "vector-search"))]
mod ensemble_bloom_boundary_tests;

#[cfg(all(test, feature = "vector-search"))]
mod graph_vector_boundary_tests;

#[cfg(all(test, feature = "vector-search"))]
mod hnsw_budget_pq_rerank_boundary_tests;

#[cfg(all(test, feature = "vector-search"))]
mod hnsw_litune_quake_tests;

