//! 多引擎向量搜索路由器
//!
//! 实现成熟度: [Partial]
//!
//! 根据数据量、查询模式自动选择最优引擎：
//! - 小数据集 (<10K)：HNSW（内存紧凑，图搜索快）
//! - 中等数据集 (10K-100K)：HNSW + GPU 批量距离
//! - 大数据集 (>100K)：IVF-PQ（构建快，内存低，搜索快）
//! - 批量查询 (>32 条)：GPU 加速距离计算

mod adaptive;
mod router_core;
mod router_search;
mod router_search_helpers;

pub use adaptive::{EngineType, RouterConfig};
pub use router_core::VectorEngineRouter;
