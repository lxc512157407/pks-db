<<<<<<< HEAD
﻿﻿/// HNSW 向量索引模块
=======
/// 向量索引模块 — 多引擎架构
>>>>>>> 6d62a40accac4ce93e8048313e5f55d2ebe2fb7c
///
/// 支持三种索引引擎，根据数据量自动路由：
/// - HNSW: 小中数据集（<10万），高精度图搜索
/// - IVF-PQ: 大数据集（>10万），高速度低内存
/// - GPU 加速: 批量查询（>32条）时自动启用
///
/// 子模块：
/// - distance: 向量距离计算（SIMD 优化的 Cosine / L2 / InnerProduct）
/// - hnsw: HNSW 索引核心（多层图结构、beam search、heuristic neighbor selection）
/// - hnsw_ops: HNSW 内部操作方法（贪心搜索、层搜索、邻居链接等）
/// - ivf_pq: IVF-PQ 索引（倒排文件 + 乘积量化）
/// - engine_router: 多引擎路由器（自动选择最优引擎）
/// - sq: 标量量化（float32 → int8，4:1 压缩）
/// - store: 向量存储管理器（高层封装，支持元数据和 GPU 暴力搜索）
mod distance;
mod engine_router;
mod hnsw;
mod hnsw_ops;
mod ivf_pq;
mod meta_codec;
mod persist;
mod sq;
mod store;

#[cfg(test)]
mod tests;

// 重导出公共类型，保持外部接口不变
pub use distance::{distance, normalize, DistanceMetric};
pub use engine_router::{EngineType, RouterConfig, VectorEngineRouter};
pub use hnsw::{HnswConfig, HnswIndex, VectorId};
pub use ivf_pq::{IvfPqConfig, IvfPqIndex};
pub use persist::{load_store, save_store};
pub use sq::{SqCodec, SqConfig};
pub use store::{meta_lookup, SearchResult, VectorStore};
