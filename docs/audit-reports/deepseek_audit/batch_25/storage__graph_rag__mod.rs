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
//!
//! 实现成熟度: [Partial]

mod community;
mod engine;
mod engine_build;
mod engine_helpers;
mod engine_insert;
mod extractor;
mod gnn_search;
mod rerank;
mod ripple;

#[cfg(test)]
mod community_tests;
#[cfg(test)]
mod graph_rag_extractor_tests;
#[cfg(test)]
mod rerank_tests;
#[cfg(test)]
mod round49_graph_rag_boundary_tests;
#[cfg(test)]
mod storage_graph_rag_tests;
#[cfg(test)]
mod tests;

pub use community::{Community, detect_communities};
pub use engine::{GraphRagEngine, GraphRagResult, ScoreBreakdown};
pub use engine_build::{build_communities_response, build_graph_rag_search_response};
pub use extractor::{EntityExtractor, ExtractedTriple, ExtractorConfig};
pub use rerank::{RerankConfig, graph_rerank};
pub use ripple::{RippleConfig, RippleEntity, semantic_ripple};
