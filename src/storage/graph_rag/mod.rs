//! GraphRAG 融合引擎 — 知识图谱增强检索
//!
//! 模块拆分：
//!   - extractor: 实体抽取（共现窗口 + 模式匹配）
//!   - ripple: 语义涟漪搜索（BFS 扩散 + 热点加成）
//!   - community: 社区发现（简化 Louvain）
//!   - rerank: 图感知重排序（社区 + 连接度 + 路径验证）
//!   - engine: GraphRagEngine 统一编排
//!   - gnn_search: GNN 增强搜索（GNN-RAG + D-RAG + DIGRA）
//!   - tests: 单元测试

mod extractor;
mod ripple;
mod community;
mod rerank;
mod engine;
mod gnn_search;

pub use extractor::{ExtractorConfig, ExtractedTriple, EntityExtractor};
pub use ripple::{RippleConfig, RippleEntity, semantic_ripple};
pub use community::{Community, detect_communities};
pub use rerank::{RerankConfig, graph_rerank};
pub use engine::{GraphRagResult, ScoreBreakdown, GraphRagEngine, build_graph_rag_search_response, build_communities_response};
