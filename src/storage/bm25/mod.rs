//! BM25 全文检索引擎 — Plan34 S2-4 后的根包侧布局
//!
//! 纯算法域（index/rrf/predictor）已迁 crates/pks-fulltext；本模块为其薄
//! re-export 门面，保持全库 `crate::storage::bm25::` 引用零改动。
//!
//! 留根文件（依赖根包 vector 域，S3 随 pks-vector 归位）：
//! - hybrid.rs：HybridSearcher（BM25 + HNSW + RRF 桥接）
//! - tests.rs：域内测试（引 hybrid）
//! - bench.rs / bench_cases.rs：死文件（mod 声明 a5d08012 已删，历史遗留）

pub use pks_fulltext::bm25::*;

// hybrid 模块引用 vector-search 的 VectorStore，仅在 vector-search 开启时编译
#[cfg(feature = "vector-search")]
mod hybrid;
#[cfg(feature = "vector-search")]
pub use hybrid::HybridSearcher;

#[cfg(test)]
mod tests;
