mod distance;
mod engine_router;
pub(crate) mod ensemble_bloom;
pub(crate) mod gptuner;
mod graph_gnn_rag;
mod graph_vector;
mod hnsw;
mod hnsw_ops;
pub(crate) mod hybrid_optimizer;
pub(crate) mod id_compression;
pub(crate) mod ivf2;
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
pub(crate) mod watermark;

#[cfg(test)]
mod tests;

pub use distance::{distance, normalize, DistanceMetric};
pub use engine_router::{EngineType, RouterConfig, VectorEngineRouter};
pub use gptuner::{DatasetProfile, GPTuner, GPTunerConfig, GPTunerStats, TuningRecommendation};
pub use graph_vector::{GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery, HybridResult};
pub use hnsw::{HnswConfig, HnswIndex, VectorId};
pub use ivf2::{AttrFilter, AttrValue, Ivf2Config, Ivf2Index};
pub use ivf_pq::{IvfPqConfig, IvfPqIndex};
pub use litune::{LiTuneConfig, LiTuneOptimizer, LiTuneStats, QueryObservation, TunableParam};
pub use persist::{load_store, save_store};
pub use rbac::{Permission, Role, User, VectorRbac};
pub use semantic_cache::{SemanticCacheConfig, SemanticCacheOptimizer, SemanticCacheStats};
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
