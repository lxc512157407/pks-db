//! 语义缓存增强 + RL RAG 检索优化器
//!
//! 实现成熟度: [Partial]
//!
//! - Proximity (EuroMLSys 2025): 近似 KV 缓存复用相似查询的检索结果，延迟降 59%
//! - R3 (NeurIPS 2025): 用 RL 训练检索器，基于 RAG 最终生成质量自改进
//! - vCache (Berkeley): 每个缓存条目独立学习最优相似度阈值
//! - SmartCache (NeurIPS 2025): 上下文感知多轮对话缓存 + 语义感知淘汰策略

mod cache_core;
mod rl_rag;

pub use cache_core::{
    MAX_ENTRIES_RUNTIME, SemanticCacheConfig, SemanticCacheOptimizer, SemanticCacheStats,
    effective_max_entries,
};
pub use rl_rag::{SmartCacheManager, VCacheThresholdManager};
