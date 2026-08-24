//! 嵌套层（Plan34 S3-a1）：保持根包 `storage::vector` 路径形态，
//! 域内 mod.rs 相对引用与 cfg 门控原样迁移。

pub mod bm25;
pub mod vector;
pub mod diskann;
pub mod quotient_filter;
#[cfg(feature = "vector-search")]
pub mod hnsw_persist;