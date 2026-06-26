//! 实现成熟度: [Partial]
///
/// Vamana 图结构模块 — DiskANN 核心图
///
/// 单层有向图，用于磁盘友好的 ANN 搜索。
/// 使用 PQ 距离进行图导航，alpha-diversity 进行邻居选择。
/// 模块拆分为：
/// - `config`: Vamana 配置
/// - `graph`: 图构建和搜索
mod config;
mod graph;
mod graph_helpers;

pub use config::VamanaConfig;
pub use graph::{VamanaGraph, VamanaNode};
