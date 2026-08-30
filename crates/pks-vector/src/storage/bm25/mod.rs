//! BM25 hybrid 桥接（Plan34 S3 尾批自根包归位）
//!
//! HybridSearcher = pks-fulltext 的 BM25 算法件 + 本 crate 的 VectorStore；
//! 纯算法域（index/rrf/predictor）仍在 pks-fulltext，此处仅组合层。

#[cfg(feature = "vector-search")]
mod hybrid;
#[cfg(feature = "vector-search")]
pub use hybrid::HybridSearcher;

#[cfg(all(test, feature = "vector-search"))]
mod tests;
