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
// A③（2026-10-24）：图遍历元数据过滤复用同一份二进制 meta 匹配器——
// `knn_graph_filtered_search_meta`（state 路径）与 `execute_vector_search`
// 的过滤语义必须同源，禁止出现第二套比较器。
pub(crate) use search_ops_helpers::match_binary_meta;
