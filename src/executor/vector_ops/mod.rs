//! 向量检索模块 - 负责向量搜索、文本搜索、混合搜索
//!
//! 职责：
//! 1. 向量相似度搜索（HNSW / 暴力扫描）+ 元数据过滤 + 分页
//! 2. BM25 文本检索
//! 3. 混合检索（向量 + 文本 RRF 融合）
//! 4. 向量索引维护（自动索引、压缩）
//!
//! 论文支撑：
//! - P-HNSW: Crash-Consistent HNSW (2025)
//! - Gorgeous: Data Layout for Disk-based Search (SIGMOD 2026)

mod index_ops;
mod search_ops;
mod search_ops_helpers;
#[cfg(all(feature = "vector-search", feature = "fulltext"))]
mod text_hybrid_ops;

pub(crate) use search_ops_helpers::build_search_results_public;
