//! BM25 全文检索引擎 — 根包侧薄转发门面
//!
//! - 纯算法域（index/rrf/predictor）：crates/pks-fulltext（Plan34 S2-4）
//! - hybrid 桥接（BM25+HNSW+RRF，HybridSearcher）与域内测试：
//!   crates/pks-vector（Plan34 S3 尾批，随 VectorStore 归位）
//! - 本模块 re-export 保持全库 `crate::storage::bm25::` 路径零改动
//! - bench.rs / bench_cases.rs：死文件（mod 声明 a5d08012 已删，历史遗留）

pub use pks_fulltext::bm25::*;

#[cfg(feature = "vector-search")]
pub use pks_vector::HybridSearcher;
