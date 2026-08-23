//! GNN-RAG 图神经检索 + D-RAG 可微检索 + DIGRA 动态图索引
//!
//! 实现成熟度: [Partial]
//!
//! - GNN-RAG (ACL Findings 2025, UMN): GNN 学习节点重要性，多跳推理 F1 提升
//! - D-RAG (EMNLP 2025): 检索器+生成器端到端联合优化
//! - DIGRA (SIGMOD 2025): 范围过滤 ANN 搜索的动态图索引

pub mod differentiable;
mod digra;
pub mod retriever;

pub use differentiable::DifferentiableRetriever;
pub use digra::{DigraIndex, RangeFilter};
pub use retriever::{GnnRagRetriever, GraphEdge, GraphNode};
