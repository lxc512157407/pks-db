//! 知识图谱推理引擎 — 基于 SIGMOD'25 Atom
//!
//! Atom: An Efficient Query Serving System for Embedding-based Knowledge
//! Graph Reasoning with Operator-level Batching
//!
//! 核心架构：
//!   - 三元组存储（Subject-Predicate-Object）
//!   - 嵌入式推理（基于规则的推理 + 路径推理）
//!   - 算子级批处理（Operator-level Batching）
//!   - 混合调度策略（Hybrid Scheduling）
//!   - 双级流水线（Two-level Pipeline）
//!
//! 实现成熟度: [Partial]

pub mod batch;
pub mod graph;
pub mod manager;
pub mod query;
pub mod reasoning;
pub mod types;

#[cfg(test)]
mod kg_reasoner_manager_tests;
#[cfg(test)]
mod tests;

// 重导出所有公共类型，保持外部 API 不变
pub use batch::{BatchOp, OpBatchProcessor, ScheduleMode};
pub use graph::{KgStats, KnowledgeGraph};
pub use manager::KgManager;
pub use types::{AggType, InferenceRule, ReasoningOp, ReasoningResult, Triple, TriplePattern};
