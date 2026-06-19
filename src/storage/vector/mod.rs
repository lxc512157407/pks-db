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
mod distance;
mod distance_neon;
mod engine_router;
pub(crate) mod ensemble_bloom;
pub(crate) mod gptuner;
mod gptuner_helpers;
pub(crate) mod graph_gnn_rag;
mod graph_vector;
mod hnsw;
mod hnsw_ops;
pub(crate) mod hybrid_optimizer;
pub(crate) mod id_compression;
pub(crate) mod ivf2;
mod ivf2_helpers;
pub(crate) mod ivf_pq;
pub(crate) mod litune;
mod meta_codec;
pub(crate) mod pdx_layout;
mod persist;
pub(crate) mod quake_adaptive;
pub(crate) mod rbac;
pub(crate) mod self_learning;
pub(crate) mod semantic_cache;
pub(crate) mod sq;
mod store;
pub(crate) mod svfusion;
pub(crate) mod transql;
pub(crate) mod turbo_quant;
pub(crate) mod vector_stream;
mod vector_stream_helpers;
pub(crate) mod watermark;
mod watermark_helpers;

pub use crack_ivf::{CrackIvfConfig, CrackIvfIndex};
pub use distance::{distance, normalize, DistanceMetric};
pub use distance_neon::distance_neon;
pub use engine_router::{EngineType, RouterConfig, VectorEngineRouter};
pub use gptuner::{DatasetProfile, GPTuner, GPTunerConfig, GPTunerStats, TuningRecommendation};
pub use graph_vector::{GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery, HybridResult};
pub use hnsw::{HnswConfig, HnswIndex, SearchBudget, VectorId};
pub use ivf2::{AttrFilter, AttrValue, Ivf2Config, Ivf2Index};
pub use ivf_pq::{IvfPqConfig, IvfPqIndex};
pub use litune::{
    DotKnobSelector, LiTuneConfig, LiTuneOptimizer, LiTuneStats, QueryObservation, TunableParam,
};
pub use persist::{load_store, save_store};
pub use rbac::{Permission, Role, User, VectorRbac};
pub use semantic_cache::{
    SemanticCacheConfig, SemanticCacheOptimizer, SemanticCacheStats, SmartCacheManager,
    VCacheThresholdManager,
};
pub use sq::{SqCodec, SqConfig};
pub use store::{meta_lookup, SearchResult, VectorStore};
pub use svfusion::{SVFusionConfig, SVFusionEngine, SVFusionStats};
pub use transql::{
    QueryFeatures, QueryIntent, RerankFeatures, SearchIntentParams, TransqlConfig, TransqlEngine,
    TransqlStats,
};
pub use vector_stream::{
    StreamEvent, StreamOperator, StreamResult, VectorStreamConfig, VectorStreamEngine,
};
pub use watermark::{VectorWatermark, WatermarkConfig, WatermarkVerifyResult};

#[cfg(test)]
mod tests;
