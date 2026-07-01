//! 近似查询缓存（AI Query Approximation — SIGMOD 2026）
//!
//! 对高频重复查询做近似缓存，降低计算成本：
//! 1. 查询指纹：对 (table, filters, fields) 生成缓存键
//! 2. 二进制缓存：结果序列化为紧凑二进制，避免 HashMap clone 开销
//! 3. 增量更新：表变更时只失效相关缓存（基于 observer 事件）
//! 4. 语义近似匹配：相似查询可以命中缓存（基于 filter 特征向量余弦相似度）
//!
//! 实现成熟度: [Partial]

mod api;
mod cache;

pub use api::{
    cache_clear, cache_configure, cache_get, cache_put, cache_stats, invalidate_table,
    query_fingerprint, ApproxQueryCache,
};
pub use cache::decode_rows_binary;
