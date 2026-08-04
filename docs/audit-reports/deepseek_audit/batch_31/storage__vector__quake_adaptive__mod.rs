//! Quake 自适应向量索引 + LAI v2 查询预测索引 + UTune 不确定性索引调优
//!
//! 实现成熟度: [Partial]
//!
//! - Quake (SIGMOD 2026): 自适应向量索引 — 按查询负载自动 split/merge 分区
//! - LAI v2 (arXiv 2025, UNB): 学习型自适应索引 + 查询负载预测
//! - UTune (arXiv 2026, 复旦 + MSRA): 不确定性感知的在线索引调优
//!
//! 设计原则：纯 Rust，零外部依赖，嵌入式友好

pub mod partition;
pub mod predictor;
pub mod selector;

pub use partition::{PartitionAction, QuakePartitionManager};
pub use predictor::{QueryRange, QueryWorkloadPredictor};
pub use selector::{IndexCandidate, UTuneIndexSelector};
