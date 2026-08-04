//! 实现成熟度: [Full]
mod async_prefetch;
mod engine;
mod engine_helpers;
/// SVFusion — CPU-GPU-Disk 协同实时向量搜索模块 (VLDB 2026)
///
/// 模块拆分为：
/// - `types`: 配置、统计和枚举类型
/// - `engine`: SVFusionEngine 核心实现
/// - `async_prefetch`: tokio 异步预取框架（W12 新增）
/// - `vector_store`: 向量持久化存储（W12 新增，真实 Disk I/O）
mod types;
mod vector_store;

pub use engine::SVFusionEngine;
pub use types::{SVFusionConfig, SVFusionStats};
